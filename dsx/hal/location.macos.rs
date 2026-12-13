//! The Mac's location through CoreLocation, for the guest's GNSS HAL.
//!
//! The location manager lives on the main thread, whose run loop delivers its fixes and
//! permission changes; they are passed on to the bridge's channel as they come.

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use dsx_base::objc::{class, OnMain};
use dsx_protocol::queue::Sender;
use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ClassBuilder, Sel};
use objc2::sel;

use crate::location::{fix, Access, AccessWatch, LocationEvent, LocationProvider, RawLocation};

#[link(name = "CoreLocation", kind = "framework")]
extern "C" {}

#[repr(C)]
#[derive(Clone, Copy)]
struct Coordinate {
    latitude: f64,
    longitude: f64,
}

// CoreLocation declares the coordinate as an unnamed structure.
unsafe impl Encode for Coordinate {
    const ENCODING: Encoding = Encoding::Struct("?", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl RefEncode for Coordinate {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

/// `kCLErrorDenied`.
const ERROR_DENIED: isize = 1;
/// `kCLErrorLocationUnknown`: no fix yet, which CoreLocation goes on looking for.
const ERROR_UNKNOWN: isize = 0;

static EVENTS: Mutex<Option<Sender<LocationEvent>>> = Mutex::new(None);

/// The follower's callback for a change of the location permission, while it watches.
static ACCESS: Mutex<Option<Box<dyn Fn() + Send + Sync>>> = Mutex::new(None);

/// The location manager that hears permission changes for [`ACCESS`] while location
/// services are off and nothing runs.
struct Watching {
    manager: Retained<AnyObject>,
    _delegate: Retained<AnyObject>,
}

// Only touched on the main thread, where `on_main` runs.
unsafe impl Send for Watching {}

static WATCHING: Mutex<Option<Watching>> = Mutex::new(None);

/// The short name of the subsystem that lends the location, which macOS lists the program by
/// and the guest's apps are told was not allowed. Set once, by [`CoreLocation::new`].
static SUBSYSTEM: OnceLock<&'static str> = OnceLock::new();

fn subsystem() -> &'static str {
    SUBSYSTEM.get().copied().unwrap_or_default()
}

/// Ends the watch of the permission: the callback goes, and the manager with it, on the main
/// thread `on_main` hands the work to.
struct AccessWatched {
    on_main: OnMain,
}

impl Drop for AccessWatched {
    fn drop(&mut self) {
        if let Ok(mut access) = ACCESS.lock() {
            *access = None;
        }
        (self.on_main)(Box::new(|| {
            let watching = WATCHING.lock().ok().and_then(|mut w| w.take());
            if let Some(watching) = watching {
                // SAFETY: the manager made on this thread, let go of its delegate.
                unsafe {
                    let _: () = msg_send![
                        &*watching.manager,
                        setDelegate: std::ptr::null::<AnyObject>()
                    ];
                }
            }
        }));
    }
}

fn emit(event: LocationEvent) {
    if let Ok(events) = EVENTS.lock() {
        if let Some(events) = events.as_ref() {
            let _ = events.send(event);
        }
    }
}

unsafe fn status_of(manager: *mut AnyObject) -> i32 {
    let responds: bool = msg_send![manager, respondsToSelector: sel!(authorizationStatus)];
    if responds {
        msg_send![manager, authorizationStatus]
    } else {
        msg_send![
            class(c"CLLocationManager").expect("checked"),
            authorizationStatus
        ]
    }
}

unsafe extern "C-unwind" fn did_update(
    _this: &AnyObject,
    _: Sel,
    _manager: *mut AnyObject,
    locations: *mut AnyObject,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let location: *mut AnyObject = msg_send![locations, lastObject];
        if location.is_null() {
            return;
        }
        let coordinate: Coordinate = msg_send![location, coordinate];
        let date: *mut AnyObject = msg_send![location, timestamp];
        let raw = RawLocation {
            latitude: coordinate.latitude,
            longitude: coordinate.longitude,
            horizontal_accuracy: msg_send![location, horizontalAccuracy],
            altitude: msg_send![location, altitude],
            vertical_accuracy: msg_send![location, verticalAccuracy],
            speed: msg_send![location, speed],
            course: msg_send![location, course],
            timestamp: if date.is_null() {
                0.0
            } else {
                msg_send![date, timeIntervalSince1970]
            },
        };
        if let Some(fix) = fix(&raw) {
            emit(LocationEvent::Fix(fix));
        }
    }));
}

unsafe extern "C-unwind" fn did_change_authorization(
    _this: &AnyObject,
    _: Sel,
    manager: *mut AnyObject,
) {
    if let Ok(watching) = ACCESS.lock() {
        if let Some(changed) = watching.as_ref() {
            changed();
        }
    }
    if let Some((access, detail)) = access(status_of(manager), subsystem()) {
        emit(LocationEvent::Status { access, detail });
    }
}

unsafe extern "C-unwind" fn did_fail(
    _this: &AnyObject,
    _: Sel,
    _manager: *mut AnyObject,
    error: *mut AnyObject,
) {
    let code: isize = if error.is_null() {
        -1
    } else {
        msg_send![error, code]
    };
    let event = match code {
        ERROR_UNKNOWN => return,
        ERROR_DENIED => LocationEvent::Status {
            access: Access::Denied,
            detail: format!("the user did not allow {} to use the location", subsystem()),
        },
        code => LocationEvent::Status {
            access: Access::Unavailable,
            detail: format!("location services failed (CoreLocation error {code})"),
        },
    };
    emit(event);
}

fn delegate_class() -> Result<&'static AnyClass, String> {
    static CLASS: OnceLock<Result<&'static AnyClass, String>> = OnceLock::new();
    CLASS
        .get_or_init(|| unsafe {
            let mut b = ClassBuilder::new(c"HostLocationDelegate", class(c"NSObject")?)
                .ok_or("the location delegate class is already defined")?;
            b.add_method(
                sel!(locationManager:didUpdateLocations:),
                did_update as unsafe extern "C-unwind" fn(_, _, _, _),
            );
            b.add_method(
                sel!(locationManagerDidChangeAuthorization:),
                did_change_authorization as unsafe extern "C-unwind" fn(_, _, _),
            );
            b.add_method(
                sel!(locationManager:didFailWithError:),
                did_fail as unsafe extern "C-unwind" fn(_, _, _, _),
            );
            Ok(b.register())
        })
        .clone()
}

struct Running {
    manager: Retained<AnyObject>,
    _delegate: Retained<AnyObject>,
}

// Only touched on the main thread, where `on_main` runs.
unsafe impl Send for Running {}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

/// CoreLocation, as the guest's location bridge runs it: for the subsystem `subsystem` (its
/// short name, which macOS lists the program by), on the main thread `on_main` hands the work
/// to, whose run loop delivers CoreLocation's callbacks.
pub struct CoreLocation {
    on_main: OnMain,
}

impl CoreLocation {
    pub fn new(subsystem: &'static str, on_main: OnMain) -> CoreLocation {
        let _ = SUBSYSTEM.set(subsystem);
        CoreLocation { on_main }
    }
}

impl LocationProvider for CoreLocation {
    fn start(
        &mut self,
        interval: Duration,
        events: Sender<LocationEvent>,
    ) -> Result<(), (Access, String)> {
        let enabled: bool = unsafe {
            let class = class(c"CLLocationManager").map_err(|why| (Access::Unavailable, why))?;
            msg_send![class, locationServicesEnabled]
        };
        if !enabled {
            return Err((
                Access::Denied,
                "location services are turned off on this Mac".into(),
            ));
        }
        delegate_class().map_err(|why| (Access::Unavailable, why))?;
        *EVENTS
            .lock()
            .map_err(|_| (Access::Unavailable, "lock failed".into()))? = Some(events);
        // A fix about as often as asked: move far enough at walking pace in the interval.
        let distance = (interval.as_secs_f64() * 1.5).max(1.0);
        (self.on_main)(Box::new(move || unsafe {
            let (Ok(manager_class), Ok(delegate_class)) =
                (class(c"CLLocationManager"), delegate_class())
            else {
                return;
            };
            let manager: Option<Retained<AnyObject>> = msg_send![manager_class, new];
            let delegate: Option<Retained<AnyObject>> = msg_send![delegate_class, new];
            let (Some(manager), Some(delegate)) = (manager, delegate) else {
                return;
            };
            let _: () = msg_send![&*manager, setDelegate: &*delegate];
            // kCLLocationAccuracyBest.
            let _: () = msg_send![&*manager, setDesiredAccuracy: -1.0f64];
            let _: () = msg_send![&*manager, setDistanceFilter: distance];
            let _: () = msg_send![&*manager, requestWhenInUseAuthorization];
            let _: () = msg_send![&*manager, startUpdatingLocation];
            if let Ok(mut running) = RUNNING.lock() {
                *running = Some(Running {
                    manager,
                    _delegate: delegate,
                });
            }
        }));
        Ok(())
    }

    fn watch_access(
        &mut self,
        changed: Box<dyn Fn() + Send + Sync>,
    ) -> Result<AccessWatch, String> {
        delegate_class()?;
        *ACCESS.lock().map_err(|_| "lock failed".to_string())? = Some(changed);
        // A manager with the delegate hears the switch for location services, and the
        // user's permission for the subsystem, turned: CoreLocation calls
        // locationManagerDidChangeAuthorization: on each.
        (self.on_main)(Box::new(|| unsafe {
            let (Ok(manager_class), Ok(delegate_class)) =
                (class(c"CLLocationManager"), delegate_class())
            else {
                return;
            };
            let manager: Option<Retained<AnyObject>> = msg_send![manager_class, new];
            let delegate: Option<Retained<AnyObject>> = msg_send![delegate_class, new];
            let (Some(manager), Some(delegate)) = (manager, delegate) else {
                return;
            };
            let _: () = msg_send![&*manager, setDelegate: &*delegate];
            if let Ok(mut watching) = WATCHING.lock() {
                *watching = Some(Watching {
                    manager,
                    _delegate: delegate,
                });
            }
        }));
        Ok(Box::new(AccessWatched {
            on_main: self.on_main,
        }))
    }

    fn stop(&mut self) {
        if let Ok(mut events) = EVENTS.lock() {
            *events = None;
        }
        (self.on_main)(Box::new(|| {
            let running = RUNNING.lock().ok().and_then(|mut r| r.take());
            if let Some(running) = running {
                unsafe {
                    let _: () = msg_send![&*running.manager, stopUpdatingLocation];
                    let _: () =
                        msg_send![&*running.manager, setDelegate: std::ptr::null::<AnyObject>()];
                }
            }
        }));
    }
}

/// The access a `CLAuthorizationStatus` gives, for the subsystem `subsystem` (its short name,
/// which macOS lists the program by). `None` while the user has not been asked yet.
pub fn access(status: i32, subsystem: &str) -> Option<(Access, String)> {
    match status {
        0 => None,
        1 => Some((
            Access::Denied,
            "location services are restricted on this Mac".into(),
        )),
        2 => Some((
            Access::Denied,
            format!(
                "{subsystem} may not use the location; allow it in System Settings, Privacy & \
                 Security, Location Services"
            ),
        )),
        3 | 4 => Some((Access::Allowed, format!("{subsystem} may use the location"))),
        _ => Some((
            Access::Unavailable,
            "location services report an unknown state".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr26_the_users_permission_decides_access() {
        assert_eq!(access(0, "the subsystem"), None);
        assert_eq!(access(2, "the subsystem").unwrap().0, Access::Denied);
        assert_eq!(access(1, "the subsystem").unwrap().0, Access::Denied);
        assert_eq!(access(3, "the subsystem").unwrap().0, Access::Allowed);
        assert_eq!(access(4, "the subsystem").unwrap().0, Access::Allowed);
    }
}
