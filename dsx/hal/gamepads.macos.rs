//! Game controllers through the GameController framework: Xbox, PlayStation, Switch and
//! MFi controllers, read as the extended gamepad profile, with their motors run through
//! Core Haptics. GameController and NSWorkspace call back on the main queue, so the subsystem
//! hands its way to run work there (`on_main`).
//!
//! Whether the controllers reach the guest follows the app in front ([`follow_front`]): the
//! Mac tells every program when another app comes to the front (`NSWorkspace`'s
//! `didActivateApplicationNotification`); nothing asks on a timer.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use dsx_base::objc::{class, ns_string, string_of, OnMain};
use objc2::msg_send;
use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::AnyObject;

use crate::gamepads::{
    battery_percent, intensity, state, ExtendedGamepad, GamepadDetails, GamepadInfo, GamepadLink,
    GamepadState, MAX_PADS,
};

/// Where the controllers connected now go after each change: every controller, its state and
/// what the Games page shows of it.
pub type PadSink = Arc<dyn Fn(Vec<(GamepadInfo, GamepadState, GamepadDetails)>) + Send + Sync>;

/// The key that names a controller for the user's choice on the Games page. GameController
/// gives no serial number, so a controller is named by its kind and maker and by how many of
/// the same are connected before it: the same controller connected again alone keeps its
/// choice.
pub fn key_of(category: &str, vendor: &str, ordinal: usize) -> String {
    let clean = |text: &str| -> String {
        text.chars()
            .map(|c| if c.is_control() || c == ':' { '-' } else { c })
            .collect()
    };
    format!(
        "gamecontroller:{}:{}:{ordinal}",
        clean(category.trim()),
        clean(vendor.trim())
    )
}

/// What the Games page shows of a controller GameController reads: the framework does not say
/// how it is linked.
pub fn details(key: String, battery_percent: Option<u8>) -> GamepadDetails {
    GamepadDetails {
        key,
        interface_name: "GameController".into(),
        link: GamepadLink::Unknown,
        battery_percent,
    }
}

#[link(name = "GameController", kind = "framework")]
extern "C" {}
#[link(name = "CoreHaptics", kind = "framework")]
extern "C" {}

/// How long one rumble runs unless the guest changes it first; the guest's own rumbles
/// are shorter and always end with a zero.
const RUMBLE_SECONDS: f64 = 30.0;

unsafe fn pressed(element: *mut AnyObject) -> bool {
    !element.is_null() && msg_send![element, isPressed]
}

unsafe fn value(element: *mut AnyObject) -> f32 {
    if element.is_null() {
        0.0
    } else {
        msg_send![element, value]
    }
}

unsafe fn axes(stick: *mut AnyObject) -> (f32, f32) {
    if stick.is_null() {
        return (0.0, 0.0);
    }
    (
        value(msg_send![stick, xAxis]),
        value(msg_send![stick, yAxis]),
    )
}

unsafe fn read_pad(pad: *mut AnyObject) -> ExtendedGamepad {
    let dpad: *mut AnyObject = msg_send![pad, dpad];
    let button = |name: objc2::runtime::Sel| -> bool {
        let responds: bool = msg_send![pad, respondsToSelector: name];
        responds && pressed(msg_send![pad, performSelector: name])
    };
    ExtendedGamepad {
        a: pressed(msg_send![pad, buttonA]),
        b: pressed(msg_send![pad, buttonB]),
        x: pressed(msg_send![pad, buttonX]),
        y: pressed(msg_send![pad, buttonY]),
        left_shoulder: pressed(msg_send![pad, leftShoulder]),
        right_shoulder: pressed(msg_send![pad, rightShoulder]),
        options: button(objc2::sel!(buttonOptions)),
        menu: pressed(msg_send![pad, buttonMenu]),
        home: button(objc2::sel!(buttonHome)),
        left_thumb: button(objc2::sel!(leftThumbstickButton)),
        right_thumb: button(objc2::sel!(rightThumbstickButton)),
        up: !dpad.is_null() && pressed(msg_send![dpad, up]),
        down: !dpad.is_null() && pressed(msg_send![dpad, down]),
        left: !dpad.is_null() && pressed(msg_send![dpad, left]),
        right: !dpad.is_null() && pressed(msg_send![dpad, right]),
        left_stick: axes(msg_send![pad, leftThumbstick]),
        right_stick: axes(msg_send![pad, rightThumbstick]),
        left_trigger: value(msg_send![pad, leftTrigger]),
        right_trigger: value(msg_send![pad, rightTrigger]),
    }
}

/// The battery of `controller` in percent, when it has one GameController can read.
unsafe fn battery(controller: *mut AnyObject) -> Option<u8> {
    let responds: bool = msg_send![controller, respondsToSelector: objc2::sel!(battery)];
    if !responds {
        return None;
    }
    let battery: *mut AnyObject = msg_send![controller, battery];
    if battery.is_null() {
        return None;
    }
    let level: f32 = msg_send![battery, batteryLevel];
    battery_percent(level)
}

unsafe fn category(controller: *mut AnyObject) -> String {
    let responds: bool = msg_send![controller, respondsToSelector: objc2::sel!(productCategory)];
    if responds {
        string_of(msg_send![controller, productCategory])
    } else {
        String::new()
    }
}

struct Motor {
    engine: Retained<AnyObject>,
    player: Option<Retained<AnyObject>>,
}

struct Pad {
    controller: Retained<AnyObject>,
    info: GamepadInfo,
    key: String,
    motor: Option<Motor>,
}

/// The controllers connected to the Mac, by the guest's number for each, and the
/// observers that hear them come and go. Touched on the main thread only.
#[derive(Default)]
struct Registry {
    pads: HashMap<u32, Pad>,
    next_id: u32,
    observers: Vec<Retained<AnyObject>>,
    signals: Option<PadSink>,
}

// The registry is touched on the main thread only; the mutex hands it there.
unsafe impl Send for Registry {}

static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);

fn with_registry<T>(f: impl FnOnce(&mut Registry) -> T) -> Option<T> {
    let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    registry.as_mut().map(f)
}

/// Tells the carrier every controller's state now. Runs on the main thread.
fn tell(registry: &mut Registry) {
    let Some(signals) = registry.signals.clone() else {
        return;
    };
    let mut pads: Vec<&Pad> = registry.pads.values().collect();
    pads.sort_by_key(|pad| pad.info.pad_id);
    let now: Vec<(GamepadInfo, GamepadState, GamepadDetails)> = pads
        .into_iter()
        .filter_map(|pad| unsafe {
            let gamepad: *mut AnyObject = msg_send![&*pad.controller, extendedGamepad];
            if gamepad.is_null() {
                return None;
            }
            Some((
                pad.info.clone(),
                state(pad.info.pad_id, &read_pad(gamepad)),
                details(
                    pad.key.clone(),
                    battery(Retained::as_ptr(&pad.controller) as *mut _),
                ),
            ))
        })
        .collect();
    signals(now);
}

/// Takes `controller` in and hears its values change. Runs on the main thread.
unsafe fn connected(registry: &mut Registry, controller: *mut AnyObject) {
    if registry
        .pads
        .values()
        .any(|pad| std::ptr::eq(Retained::as_ptr(&pad.controller), controller))
        || registry.pads.len() >= MAX_PADS
    {
        return;
    }
    let gamepad: *mut AnyObject = msg_send![controller, extendedGamepad];
    let Some(retained) = Retained::retain(controller) else {
        return;
    };
    if gamepad.is_null() {
        return;
    }
    registry.next_id = registry.next_id.wrapping_add(1);
    let pad_id = registry.next_id;
    let vendor = string_of(msg_send![controller, vendorName]);
    let kind = category(controller);
    let ordinal = registry
        .pads
        .values()
        .filter(|pad| pad.info.name == vendor)
        .count();
    let haptics: *mut AnyObject = msg_send![controller, haptics];
    registry.pads.insert(
        pad_id,
        Pad {
            controller: retained,
            info: GamepadInfo {
                pad_id,
                name: vendor.clone(),
                // GameController does not name the USB vendor and product.
                vendor_id: 0,
                product_id: 0,
                rumble: !haptics.is_null(),
            },
            key: key_of(&kind, &vendor, ordinal),
            motor: None,
        },
    );
    // Each change of a button, stick or trigger comes here, on the main queue.
    let changed = RcBlock::new(|_gamepad: *mut AnyObject, _element: *mut AnyObject| {
        with_registry(tell);
    });
    let _: () = msg_send![gamepad, setValueChangedHandler: &*changed];
    tell(registry);
}

/// Lets `controller` go. Runs on the main thread.
unsafe fn disconnected(registry: &mut Registry, controller: *mut AnyObject) {
    let gone: Vec<u32> = registry
        .pads
        .iter()
        .filter(|(_, pad)| std::ptr::eq(Retained::as_ptr(&pad.controller), controller))
        .map(|(pad_id, _)| *pad_id)
        .collect();
    for pad_id in &gone {
        registry.pads.remove(pad_id);
    }
    if !gone.is_empty() {
        tell(registry);
    }
}

/// The controller a connection or disconnection notification is about.
unsafe fn controller_of(note: *mut AnyObject) -> *mut AnyObject {
    if note.is_null() {
        std::ptr::null_mut()
    } else {
        msg_send![note, object]
    }
}

/// Hears the controllers the Mac has now and those that come and go, telling `signals`
/// of every change. Nothing is read on a timer: GameController calls back on the main
/// queue, which `on_main` hands the work to.
pub fn start(signals: PadSink, on_main: OnMain) {
    on_main(Box::new(move || {
        autoreleasepool(|_| unsafe {
            let Ok(class_object) = class(c"GCController") else {
                eprintln!("gamepads: this macOS has no GameController framework");
                return;
            };
            // Controllers are heard even while no window of the guest's is in front, as a game in a
            // window behind another still reads its controller.
            let responds: bool = msg_send![
                class_object,
                respondsToSelector: objc2::sel!(setShouldMonitorBackgroundEvents:)
            ];
            if responds {
                let _: () = msg_send![class_object, setShouldMonitorBackgroundEvents: true];
            }
            *REGISTRY.lock().unwrap_or_else(|e| e.into_inner()) = Some(Registry {
                signals: Some(signals),
                ..Registry::default()
            });
            let Ok(center_class) = class(c"NSNotificationCenter") else {
                return;
            };
            let Ok(queue_class) = class(c"NSOperationQueue") else {
                return;
            };
            let center: *mut AnyObject = msg_send![center_class, defaultCenter];
            let main_queue: *mut AnyObject = msg_send![queue_class, mainQueue];
            let came = RcBlock::new(|note: *mut AnyObject| {
                let controller = controller_of(note);
                with_registry(|registry| connected(registry, controller));
            });
            let went = RcBlock::new(|note: *mut AnyObject| {
                let controller = controller_of(note);
                with_registry(|registry| disconnected(registry, controller));
            });
            let none: *mut AnyObject = std::ptr::null_mut();
            let mut observers = Vec::new();
            for (name, block) in [
                ("GCControllerDidConnectNotification", &came),
                ("GCControllerDidDisconnectNotification", &went),
            ] {
                let observer: Option<Retained<AnyObject>> = msg_send![
                    center,
                    addObserverForName: &*ns_string(name),
                    object: none,
                    queue: main_queue,
                    usingBlock: &**block
                ];
                observers.extend(observer);
            }
            with_registry(|registry| registry.observers = observers);
            let list: *mut AnyObject = msg_send![class_object, controllers];
            let count: usize = if list.is_null() {
                0
            } else {
                msg_send![list, count]
            };
            for index in 0..count {
                let controller: *mut AnyObject = msg_send![list, objectAtIndex: index];
                with_registry(|registry| connected(registry, controller));
            }
            // Nothing attached yet still tells the carrier there is none.
            with_registry(tell);
        })
    }));
}

/// Runs the motors of the Mac's controllers, from any thread, on the main thread that
/// `on_main` hands the work to.
#[derive(Clone, Copy)]
pub struct Motors {
    on_main: OnMain,
}

impl Motors {
    pub fn new(on_main: OnMain) -> Motors {
        Motors { on_main }
    }

    /// Runs the motors of controller `pad_id` at these strengths until told otherwise.
    pub fn rumble(&self, pad_id: u32, strong: u16, weak: u16) {
        (self.on_main)(Box::new(move || {
            autoreleasepool(|_| unsafe {
                with_registry(|registry| {
                    if let Some(pad) = registry.pads.get_mut(&pad_id) {
                        play(pad, intensity(strong, weak));
                    }
                });
            })
        }));
    }
}

unsafe fn motor(pad: &mut Pad) -> Option<&mut Motor> {
    if pad.motor.is_none() {
        let haptics: *mut AnyObject = msg_send![&*pad.controller, haptics];
        if haptics.is_null() {
            return None;
        }
        let locality = ns_string("Default");
        let engine: Option<Retained<AnyObject>> =
            msg_send![haptics, createEngineWithLocality: &*locality];
        let engine = engine?;
        let mut error: *mut AnyObject = std::ptr::null_mut();
        let started: bool = msg_send![&*engine, startAndReturnError: &mut error];
        if !started {
            return None;
        }
        pad.motor = Some(Motor {
            engine,
            player: None,
        });
    }
    pad.motor.as_mut()
}

unsafe fn play(pad: &mut Pad, level: f32) {
    let Some(motor) = motor(pad) else {
        return;
    };
    if let Some(player) = motor.player.take() {
        let mut error: *mut AnyObject = std::ptr::null_mut();
        let _: bool = msg_send![&*player, stopAtTime: 0.0f64, error: &mut error];
    }
    if level <= 0.0 {
        return;
    }
    let (Ok(param_class), Ok(event_class), Ok(pattern_class), Ok(array_class)) = (
        class(c"CHHapticEventParameter"),
        class(c"CHHapticEvent"),
        class(c"CHHapticPattern"),
        class(c"NSArray"),
    ) else {
        return;
    };
    let param: Option<Retained<AnyObject>> = msg_send![
        { let a: Allocated<AnyObject> = msg_send![param_class, alloc]; a },
        initWithParameterID: &*ns_string("HapticIntensity"),
        value: level
    ];
    let Some(param) = param else { return };
    let params: *mut AnyObject = msg_send![array_class, arrayWithObject: &*param];
    let event: Option<Retained<AnyObject>> = msg_send![
        { let a: Allocated<AnyObject> = msg_send![event_class, alloc]; a },
        initWithEventType: &*ns_string("HapticContinuous"),
        parameters: params,
        relativeTime: 0.0f64,
        duration: RUMBLE_SECONDS
    ];
    let Some(event) = event else { return };
    let events: *mut AnyObject = msg_send![array_class, arrayWithObject: &*event];
    let empty: *mut AnyObject = msg_send![array_class, array];
    let mut error: *mut AnyObject = std::ptr::null_mut();
    let pattern: Option<Retained<AnyObject>> = msg_send![
        { let a: Allocated<AnyObject> = msg_send![pattern_class, alloc]; a },
        initWithEvents: events,
        parameters: empty,
        error: &mut error
    ];
    let Some(pattern) = pattern else { return };
    let player: Option<Retained<AnyObject>> = msg_send![
        &*motor.engine,
        createPlayerWithPattern: &*pattern,
        error: &mut error
    ];
    let Some(player) = player else { return };
    let started: bool = msg_send![&*player, startAtTime: 0.0f64, error: &mut error];
    if started {
        motor.player = Some(player);
    }
}

/// The apps that show the guest's windows, as the subsystem knows them.
pub struct FrontApps {
    /// Whether the app with this bundle identifier shows the guest's windows.
    pub shows_guest: fn(&str) -> bool,
    /// Whether the controllers still reach the guest once the app `front` (a bundle identifier)
    /// is in front, after `last`, the last app in front that showed the guest's windows. It may
    /// wait on the subsystem's service, so it is asked on a thread of its own, never on the
    /// main thread.
    pub reach_after: ReachAfter,
}

/// What [`FrontApps::reach_after`] is: asked with the app in front and the last one that showed the
/// guest's windows.
pub type ReachAfter = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

struct Front {
    /// The last app in front that showed the guest's windows.
    last: Option<String>,
    reach: bool,
    /// The observer, kept for as long as the program runs.
    observer: Option<Retained<AnyObject>>,
}

// Touched on the main thread only.
unsafe impl Send for Front {}

unsafe fn front_bundle(app: *mut AnyObject) -> String {
    if app.is_null() {
        String::new()
    } else {
        string_of(msg_send![app, bundleIdentifier])
    }
}

/// Follows the app in front and tells `active` whether the controllers reach the guest each
/// time that changes: while an app of `apps` that shows the guest's windows is in front, and
/// after, as `apps` says. The work runs on the main thread `on_main` hands it to.
pub fn follow_front(apps: FrontApps, active: Arc<dyn Fn(bool) + Send + Sync>, on_main: OnMain) {
    let front = Arc::new(Mutex::new(Front {
        last: None,
        reach: false,
        observer: None,
    }));
    on_main(Box::new(move || unsafe {
        let Ok(workspace_class) = class(c"NSWorkspace") else {
            return;
        };
        let workspace: *mut AnyObject = msg_send![workspace_class, sharedWorkspace];
        if workspace.is_null() {
            return;
        }
        let decide = {
            let (front, active, shows_guest) =
                (Arc::clone(&front), Arc::clone(&active), apps.shows_guest);
            let reach_after = Arc::clone(&apps.reach_after);
            move |bundle: String| {
                let mut state = front.lock().unwrap_or_else(|e| e.into_inner());
                if shows_guest(&bundle) {
                    state.last = Some(bundle.clone());
                    if !state.reach {
                        state.reach = true;
                        active(true);
                    }
                    return;
                }
                let Some(last) = state.last.clone() else {
                    if state.reach {
                        state.reach = false;
                        active(false);
                    }
                    return;
                };
                drop(state);
                // Asking the service waits on a socket, so it is not done on the main
                // thread; the thread ends with the answer.
                let (front, asked_active, reach_after) = (
                    Arc::clone(&front),
                    Arc::clone(&active),
                    Arc::clone(&reach_after),
                );
                let asked = std::thread::Builder::new()
                    .name("front-focus".into())
                    .spawn(move || {
                        let reaches = reach_after(&bundle, &last);
                        let mut state = front.lock().unwrap_or_else(|e| e.into_inner());
                        if state.reach != reaches {
                            state.reach = reaches;
                            asked_active(reaches);
                        }
                    });
                if asked.is_err() {
                    active(false);
                }
            }
        };
        let current: *mut AnyObject = msg_send![workspace, frontmostApplication];
        decide(front_bundle(current));
        let center: *mut AnyObject = msg_send![workspace, notificationCenter];
        let Ok(queue_class) = class(c"NSOperationQueue") else {
            return;
        };
        let main_queue: *mut AnyObject = msg_send![queue_class, mainQueue];
        let activated = RcBlock::new(move |note: *mut AnyObject| {
            if note.is_null() {
                return;
            }
            let info: *mut AnyObject = msg_send![note, userInfo];
            if info.is_null() {
                return;
            }
            let app: *mut AnyObject =
                msg_send![info, objectForKey: &*ns_string("NSWorkspaceApplicationKey")];
            decide(front_bundle(app));
        });
        let none: *mut AnyObject = std::ptr::null_mut();
        let observer: Option<Retained<AnyObject>> = msg_send![
            center,
            addObserverForName: &*ns_string("NSWorkspaceDidActivateApplicationNotification"),
            object: none,
            queue: main_queue,
            usingBlock: &*activated
        ];
        front.lock().unwrap_or_else(|e| e.into_inner()).observer = observer;
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr44_the_games_page_learns_each_mac_controllers_key_and_battery() {
        assert_eq!(
            key_of("DualSense", "DualSense Wireless Controller", 0),
            "gamecontroller:DualSense:DualSense Wireless Controller:0"
        );
        // A second controller of the same kind is told apart, and no ':' of a name splits it.
        assert_eq!(key_of("Xbox", "Pad:1", 1), "gamecontroller:Xbox:Pad-1:1");
        assert_eq!(battery_percent(0.42), Some(42));
        assert_eq!(battery_percent(1.5), Some(100));
        assert_eq!(battery_percent(-1.0), None);
        assert_eq!(battery_percent(f32::NAN), None);
        let found = details(key_of("", "Pad", 0), Some(10));
        assert_eq!(found.interface_name, "GameController");
        assert_eq!(found.link, GamepadLink::Unknown);
    }
}
