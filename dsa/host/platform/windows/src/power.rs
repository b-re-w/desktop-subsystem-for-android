//! The computer's power as Windows reports it, for the guests' battery state.
//!
//! The shared device layer reads it ([`dsx_hal::power::host`]): the power status, the power
//! setting and suspend notifications, and the memory notifications ([`WindowsMemory`]).
//! [`watch_power`] reads the power when Windows says it changed and hands each change to the
//! service's [`PowerHub`], which tells every running Android. [`follow`] keeps that watch and
//! also reads the computer's physical memory ([`read_memory`]) when Windows' memory
//! notifications or DSA's own use of memory say to, and tells the hub when the computer runs
//! short of it, so every Android gives back what it can spare.
//!
//! What stays here hands what Windows says to the [`PowerHub`], which follows every Android
//! session.
//!
//! [`PowerHub`]: dsa_host_core::power::PowerHub

#[cfg(windows)]
pub use dsx_hal::power::host::*;

// What this computer says about itself, which the shared core keeps beside the HostFacts port.
#[cfg(windows)]
pub use dsx_memory::host_facts::host::{read_installed_memory_kb, read_memory, ComputerFacts};

/// The power watch's shared state: the hub, and what the notifications said, under a lock
/// that also keeps two notifications from handing the hub their reads out of order.
#[cfg(windows)]
struct PowerFollower {
    hub: std::sync::Arc<dsa_host_core::power::PowerHub>,
    settings: std::sync::Mutex<PowerSettings>,
    /// The computer's memory as [`follow`] follows it, read along with a power notification
    /// at most every [`dsa_host_core::power::OTHER_WAKE_READ_GAP`].
    memory: Option<std::sync::Arc<dsa_host_core::power::MemoryFollow>>,
}

#[cfg(windows)]
impl PowerFollower {
    /// Reads the power now, with `setting` taken in first, and hands it to the hub. Windows
    /// woke this thread for the notification, so the memory may be read too.
    fn changed(&self, setting: Option<PowerSetting>) {
        {
            let mut settings = self.settings.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(setting) = setting {
                settings.take(setting);
            }
            if let Some(state) = read() {
                self.hub.update(settings.apply(state));
            }
        }
        if let Some(memory) = &self.memory {
            memory.woke(
                &self.hub,
                dsa_host_core::power::MemoryWake::Other,
                std::time::Instant::now(),
                read_memory,
            );
        }
    }
}

#[cfg(windows)]
unsafe extern "system" fn power_setting_callback(
    context: *const std::ffi::c_void,
    kind: u32,
    setting: *const std::ffi::c_void,
) -> u32 {
    if kind != PBT_POWERSETTINGCHANGE || setting.is_null() {
        return 0;
    }
    // SAFETY: for a power setting notification the setting is a POWERBROADCAST_SETTING: a
    // 16-byte GUID, a 32-bit length, and that many bytes of data.
    let broadcast = unsafe {
        let length = std::ptr::read_unaligned(setting.cast::<u8>().add(16).cast::<u32>());
        std::slice::from_raw_parts(setting.cast::<u8>(), 20 + length as usize)
    };
    // SAFETY: the context is the follower the watch keeps alive until it ends the
    // registrations.
    let follower = unsafe { &*(context as *const PowerFollower) };
    let decoded = decode_setting(broadcast);
    // A panic must not cross into Windows.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| follower.changed(decoded)));
    0
}

#[cfg(windows)]
#[link(name = "powrprof")]
extern "system" {
    fn PowerSettingRegisterNotification(
        setting: *const windows_sys::core::GUID,
        flags: u32,
        recipient: *const std::ffi::c_void,
        handle: *mut *mut std::ffi::c_void,
    ) -> u32;
    fn PowerSettingUnregisterNotification(handle: *mut std::ffi::c_void) -> u32;
}

/// Windows' notifications of the computer's power, handed to a hub for as long as this lives.
/// Nothing reads the power between them.
#[cfg(windows)]
pub struct PowerWatch {
    handles: Vec<*mut std::ffi::c_void>,
    /// The battery whose charging state is followed, and the handler's token.
    battery: Option<(windows::Devices::Power::Battery, i64)>,
    /// The callbacks' context; freed only after every registration ends.
    follower: *mut PowerFollower,
    /// The parameters Windows was handed, kept for as long as the registrations.
    _params: Box<DeviceNotifySubscribeParameters>,
}

// SAFETY: the handles and the follower are used only to end the registrations, from whichever
// thread drops the watch; the hub behind the follower is shared across threads already, and
// the battery is an agile WinRT object.
#[cfg(windows)]
unsafe impl Send for PowerWatch {}

/// Starts handing the computer's power to `hub` whenever Windows says it changed, until the
/// watch is dropped. Windows calls each registration back at once with the setting's value
/// now, so the hub hears the power as it is when this returns.
///
/// The power source, the charge and the saver come from power setting notifications. Whether
/// the battery charges comes from the battery's own report (`Battery.ReportUpdated`), which
/// Windows raises at once when the battery starts or stops charging, also at a full charge with
/// the power source and the charge unchanged.
///
/// With `memory`, a notification also reads the computer's memory into it, at most every
/// [`dsa_host_core::power::OTHER_WAKE_READ_GAP`], as Windows woke a thread for it anyway.
#[cfg(windows)]
pub fn watch_power(
    hub: std::sync::Arc<dsa_host_core::power::PowerHub>,
    memory: Option<std::sync::Arc<dsa_host_core::power::MemoryFollow>>,
) -> Result<PowerWatch, String> {
    let follower = Box::into_raw(Box::new(PowerFollower {
        hub,
        settings: std::sync::Mutex::new(PowerSettings::default()),
        memory,
    }));
    let params = Box::new(DeviceNotifySubscribeParameters {
        callback: power_setting_callback,
        context: follower.cast(),
    });
    let mut watch = PowerWatch {
        handles: Vec::new(),
        battery: None,
        follower,
        _params: params,
    };
    let required = [
        (GUID_ACDC_POWER_SOURCE, "the power source"),
        (GUID_BATTERY_PERCENTAGE_REMAINING, "the battery's charge"),
        (GUID_POWER_SAVING_STATUS, "battery saver"),
    ];
    for (guid, what) in required {
        match register_setting(guid, &watch._params) {
            Ok(handle) => watch.handles.push(handle),
            // Dropping the watch ends what was registered and frees the follower.
            Err(code) => {
                return Err(format!(
                    "registering for notifications of {what}: {}",
                    std::io::Error::from_raw_os_error(code as i32)
                ))
            }
        }
    }
    // Windows before 11 24H2 does not know energy saver's setting, and has battery saver,
    // registered above, in its place.
    if let Ok(handle) = register_setting(GUID_ENERGY_SAVER_STATUS, &watch._params) {
        watch.handles.push(handle);
    }
    watch.battery = match follow_charging(follower) {
        Ok(battery) => Some(battery),
        Err(why) => {
            eprintln!("power: Android will hear the battery's charging state only with its charge or power source: {why}");
            None
        }
    };
    Ok(watch)
}

#[cfg(windows)]
fn register_setting(
    guid: u128,
    params: &DeviceNotifySubscribeParameters,
) -> Result<*mut std::ffi::c_void, u32> {
    let guid = windows_sys::core::GUID::from_u128(guid);
    let mut handle: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: the parameters and their context outlive the registration, which the watch ends.
    let code = unsafe {
        PowerSettingRegisterNotification(
            &guid,
            DEVICE_NOTIFY_CALLBACK,
            (params as *const DeviceNotifySubscribeParameters).cast(),
            &mut handle,
        )
    };
    if code == 0 {
        Ok(handle)
    } else {
        Err(code)
    }
}

/// Hands the follower every change of the computer's batteries' report (charging, idle,
/// discharging, gone).
#[cfg(windows)]
fn follow_charging(
    follower: *mut PowerFollower,
) -> windows::core::Result<(windows::Devices::Power::Battery, i64)> {
    use windows::core::IInspectable;
    use windows::Devices::Power::Battery;
    use windows::Foundation::TypedEventHandler;
    let battery = Battery::AggregateBattery()?;
    // The follower's address, carried as a number so the handler can be sent to WinRT's
    // threads; the watch removes the handler before it frees the follower.
    let follower = follower as usize;
    let token = battery.ReportUpdated(&TypedEventHandler::<Battery, IInspectable>::new(
        move |_, _| {
            // SAFETY: the follower lives until the watch has removed this handler.
            let follower = unsafe { &*(follower as *const PowerFollower) };
            let _ =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| follower.changed(None)));
            Ok(())
        },
    ))?;
    Ok((battery, token))
}

#[cfg(windows)]
impl Drop for PowerWatch {
    fn drop(&mut self) {
        if let Some((battery, token)) = self.battery.take() {
            let _ = battery.RemoveReportUpdated(token);
        }
        // SAFETY: the registrations made in watch_power; once they end no callback runs, so
        // the follower can be freed.
        unsafe {
            for handle in self.handles.drain(..) {
                PowerSettingUnregisterNotification(handle);
            }
            drop(Box::from_raw(self.follower));
        }
    }
}

/// Follows the computer's power through [`watch_power`] and its memory through
/// [`WindowsMemory`] until `stop` is used, handing both to `hub`, which passes on only what
/// changed. The memory is read at the start, when Windows' low or high memory notification is
/// set, at each moment DSA changes how much memory it uses ([`PowerHub::on_memory_moment`]),
/// and with a power notification at most every
/// [`dsa_host_core::power::OTHER_WAKE_READ_GAP`]. Between them the thread sleeps with no time
/// limit.
///
/// [`PowerHub::on_memory_moment`]: dsa_host_core::power::PowerHub::on_memory_moment
#[cfg(windows)]
pub fn follow(hub: std::sync::Arc<dsa_host_core::power::PowerHub>, stop: dsa_transport::Stop) {
    use std::sync::Arc;
    let memory_follow = Arc::new(dsa_host_core::power::MemoryFollow::new());
    let _power = match watch_power(Arc::clone(&hub), Some(Arc::clone(&memory_follow))) {
        Ok(watch) => Some(watch),
        Err(why) => {
            eprintln!("power: Android will not hear when the computer's power changes: {why}");
            None
        }
    };
    let memory = match WindowsMemory::new(dsa_host_core::IDENTITY.guest) {
        Ok(memory) => Arc::new(memory),
        Err(why) => {
            eprintln!("power: Android will not hear when the computer runs short of memory: {why}");
            // The power notifications go on for as long as the service runs.
            stop.wait();
            return;
        }
    };
    {
        let memory = Arc::clone(&memory);
        hub.on_memory_moment(move |_| memory.moment());
    }
    let _stopping = {
        let memory = Arc::clone(&memory);
        stop.close_on_stop(dsa_transport::Closer::new(move || memory.stop()))
    };
    dsa_host_core::power::follow_memory(&hub, &memory_follow, &*memory);
}

/// The hosts' shared sleep events.
pub use dsa_host_core::power::{SleepEvent, SLEEP_WAIT};

/// Hands `event` to `hub`: before the computer sleeps every Android writes its data, waited
/// for at most [`SLEEP_WAIT`]; when it wakes every Android has its clock set.
pub fn on_sleep_event(hub: &dsa_host_core::power::PowerHub, event: SleepEvent) {
    hub.on_sleep_event(event);
}

// The clock that stands still while the computer sleeps, which the shared core keeps with `awake`.
#[cfg(windows)]
pub use dsx_process::awake::host::awake_time;

/// `DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS`.
#[cfg(windows)]
#[repr(C)]
struct DeviceNotifySubscribeParameters {
    callback:
        unsafe extern "system" fn(*const std::ffi::c_void, u32, *const std::ffi::c_void) -> u32,
    context: *mut std::ffi::c_void,
}

#[cfg(windows)]
#[link(name = "powrprof")]
extern "system" {
    fn PowerRegisterSuspendResumeNotification(
        flags: u32,
        recipient: *const std::ffi::c_void,
        handle: *mut *mut std::ffi::c_void,
    ) -> u32;
    fn PowerUnregisterSuspendResumeNotification(handle: *mut std::ffi::c_void) -> u32;
}

/// `DEVICE_NOTIFY_CALLBACK`.
#[cfg(windows)]
const DEVICE_NOTIFY_CALLBACK: u32 = 2;

/// Windows' suspend and resume notifications, handed to a hub for as long as this lives.
/// They come for sleep, hibernation and, on a computer with modern standby, when it goes
/// from the screen being off into its sleep.
#[cfg(windows)]
pub struct SleepWatch {
    handle: *mut std::ffi::c_void,
    /// The callback's context; freed only after the registration ends.
    context: *mut std::sync::Arc<dsa_host_core::power::PowerHub>,
    /// The parameters Windows was handed, kept for as long as the registration.
    _params: Box<DeviceNotifySubscribeParameters>,
}

// SAFETY: the handle and context are used only to end the registration, from whichever thread
// drops the watch; the hub behind the context is shared across threads already.
#[cfg(windows)]
unsafe impl Send for SleepWatch {}

#[cfg(windows)]
unsafe extern "system" fn sleep_callback(
    context: *const std::ffi::c_void,
    broadcast_type: u32,
    _setting: *const std::ffi::c_void,
) -> u32 {
    if let Some(event) = sleep_event(broadcast_type) {
        // SAFETY: the context is the hub the watch keeps alive until it ends the registration.
        let hub = unsafe { &*(context as *const std::sync::Arc<dsa_host_core::power::PowerHub>) };
        // A panic must not cross into Windows.
        let _ =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_sleep_event(hub, event)));
    }
    0
}

/// Starts handing Windows' suspend and resume notifications to `hub`, until the watch is
/// dropped.
#[cfg(windows)]
pub fn watch_sleep(
    hub: std::sync::Arc<dsa_host_core::power::PowerHub>,
) -> Result<SleepWatch, String> {
    let context = Box::into_raw(Box::new(hub));
    let params = Box::new(DeviceNotifySubscribeParameters {
        callback: sleep_callback,
        context: context.cast(),
    });
    let mut handle: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: the parameters and the context outlive the registration, which the watch ends.
    let code = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            (&*params as *const DeviceNotifySubscribeParameters).cast(),
            &mut handle,
        )
    };
    if code != 0 {
        // SAFETY: made above and never handed out.
        drop(unsafe { Box::from_raw(context) });
        return Err(format!(
            "registering for suspend and resume notifications: {}",
            std::io::Error::from_raw_os_error(code as i32)
        ));
    }
    Ok(SleepWatch {
        handle,
        context,
        _params: params,
    })
}

#[cfg(windows)]
impl Drop for SleepWatch {
    fn drop(&mut self) {
        // SAFETY: the registration made in watch_sleep; once it ends no callback runs, so the
        // context can be freed.
        unsafe {
            PowerUnregisterSuspendResumeNotification(self.handle);
            drop(Box::from_raw(self.context));
        }
    }
}
