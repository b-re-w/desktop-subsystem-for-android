//! The host's motion, light and environment sensors on Windows, read through
//! `Windows.Devices.Sensors`.
//!
//! Each kind the guest can have is the computer's default sensor of that kind: its
//! accelerometer, its gyrometer, its orientation sensor (which Windows fuses from the
//! accelerometer, the gyrometer and the magnetometer, so it points north when the computer
//! has one), its light sensor, its magnetometer, its barometer and its hinge angle sensor
//! (`HingeAngleSensor.GetDefaultAsync`). A proximity sensor has no default in Windows, so the
//! first one its device selector finds is used. A kind the computer does not have, or that
//! Windows does not let the subsystem read, has no sensor and is left out of the guest's list.
//!
//! A sensor runs only while its reading handler is attached: it is attached when the guest
//! turns the sensor on and removed when it turns it off, so Windows can power the sensor down
//! the rest of the time. Every reading comes from the sensor's `ReadingChanged` event; nothing
//! asks a sensor on a timer. The proximity and hinge sensors report only on change, so their
//! value is also read once as they start, because the guest expects such a sensor to report its
//! value when it is turned on. The readings go to the core ([`crate::sensors`]) as
//! Windows gives them, in g, degrees per second, a quaternion, lux, microtesla, hectopascals,
//! near or far with millimetres, and degrees; the core converts them.
//!
//! The readings keep the device's own axes: no sensor's `ReadingTransform` is set, so Windows
//! reports them in the built-in screen's natural orientation. The core turns them to the
//! screen as the user sees it, by the orientation this host gives it
//! ([`HostSensors::follow_screen`]): the rotation the display configuration
//! (`QueryDisplayConfig`) gives the built-in panel, which is how far the desktop is turned on
//! the screen the sensors are built into. It is read once when the sensor port starts and
//! again only when Windows announces a display change (`WM_DISPLAYCHANGE`, which Windows sends
//! every top-level window when a display's mode changes, a rotation included), which the
//! window manager's hidden settings window hears and hands to [`ScreenWatch`]; a process with no
//! window of its own has the watch make one that only hears that
//! ([`WindowsSensors::hearing_display_changes`]). An external
//! monitor does not turn with the device, so its rotation is not asked. The two agree with
//! Microsoft's own table for `ReadingTransform` and `DisplayOrientations`: a panel whose
//! desktop is turned 90 degrees clockwise (`DISPLAYCONFIG_ROTATION_ROTATE90`, Portrait on a
//! landscape panel) reads the device's y as the screen's x and the device's -x as its y,
//! which is the core's turn of 90 degrees.
//!
//! [`report_interval_ms`] is the rate rule and [`built_in_orientation`] the choice of the
//! panel's rotation, both tested without a sensor or a display.
//!
//! [`HostSensors::follow_screen`]: crate::sensors::HostSensors::follow_screen

use std::time::Duration;

use crate::sensors::{MagneticAccuracy, ScreenOrientation, PROXIMITY_FAR_CM};

/// How well a magnetometer is calibrated, from what Windows says (`MagnetometerAccuracy`: 0
/// unknown, 1 unreliable, 2 approximate, 3 high). Unknown, which a driver that does not report
/// its calibration gives for every reading, counts as high, as every other sensor here does:
/// read as low, it would have the guest's compass apps ask the user to calibrate a sensor that
/// never says it is done.
pub fn magnetic_accuracy(windows: i32) -> MagneticAccuracy {
    match windows {
        1 => MagneticAccuracy::Unreliable,
        2 => MagneticAccuracy::Medium,
        _ => MagneticAccuracy::High,
    }
}

/// A proximity sensor's far reading in centimetres, from the farthest it sees in millimetres
/// when Windows says (`MaxDistanceInMillimeters`); otherwise the usual far reading of a sensor
/// that only knows near or far.
pub fn proximity_range_cm(max_mm: Option<u32>) -> f32 {
    match max_mm {
        Some(mm) if mm > 0 => mm as f32 / 10.0,
        _ => PROXIMITY_FAR_CM,
    }
}

/// The report interval, in milliseconds, Windows is asked for when a reading is wanted about
/// every `interval`: never shorter than the sensor's `minimum_ms`, and never 0, which would
/// ask for the sensor's default rate instead.
pub fn report_interval_ms(interval: Duration, minimum_ms: u32) -> u32 {
    let asked = u32::try_from(interval.as_millis()).unwrap_or(u32::MAX);
    asked.max(minimum_ms).max(1)
}

/// The display configuration's names for a path's output technology and rotation
/// (`DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY`, `DISPLAYCONFIG_ROTATION`), kept here so the choice
/// is tested without a display.
pub mod display_config {
    pub const OUTPUT_TECHNOLOGY_INTERNAL: i32 = i32::MIN;
    pub const OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED: i32 = 11;
    pub const OUTPUT_TECHNOLOGY_UDI_EMBEDDED: i32 = 13;
    pub const ROTATION_IDENTITY: i32 = 1;
    pub const ROTATION_ROTATE90: i32 = 2;
    pub const ROTATION_ROTATE180: i32 = 3;
    pub const ROTATION_ROTATE270: i32 = 4;
}

/// How the built-in screen is turned, from the active display paths, each its output
/// technology and its rotation: the rotation of the first path to a built-in panel (one wired
/// inside the computer, as a laptop's or a tablet's is). Not turned when no built-in panel is
/// on, as with a desktop or a laptop closed on an external monitor: the device is then not
/// held in front of a screen it carries.
pub fn built_in_orientation(paths: &[(i32, i32)]) -> ScreenOrientation {
    use display_config::*;
    let built_in = paths.iter().find(|(technology, _)| {
        matches!(
            *technology,
            OUTPUT_TECHNOLOGY_INTERNAL
                | OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                | OUTPUT_TECHNOLOGY_UDI_EMBEDDED
        )
    });
    match built_in.map(|(_, rotation)| *rotation) {
        Some(ROTATION_ROTATE90) => ScreenOrientation::Deg90,
        Some(ROTATION_ROTATE180) => ScreenOrientation::Deg180,
        Some(ROTATION_ROTATE270) => ScreenOrientation::Deg270,
        // ROTATION_IDENTITY, none, or a value a later Windows adds.
        _ => ScreenOrientation::Deg0,
    }
}

pub use system::{ScreenWatch, WindowsSensors};

mod system {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use crate::sensors::{
        proximity_cm, HostReading, HostSensorInfo, HostSensors, ReadingSink, RunningSensor,
        ScreenOrientationCell, SensorKind,
    };
    use windows::core::{Error as WinError, Result as WinResult};
    use windows::Devices::Enumeration::DeviceInformation;
    use windows::Devices::Sensors::{
        Accelerometer, AccelerometerReadingChangedEventArgs, Barometer,
        BarometerReadingChangedEventArgs, Gyrometer, GyrometerReadingChangedEventArgs,
        HingeAngleSensor, HingeAngleSensorReadingChangedEventArgs, LightSensor,
        LightSensorReadingChangedEventArgs, Magnetometer, MagnetometerReadingChangedEventArgs,
        OrientationSensor, OrientationSensorReadingChangedEventArgs, ProximitySensor,
        ProximitySensorReading, ProximitySensorReadingChangedEventArgs,
    };
    use windows::Foundation::TypedEventHandler;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    use windows_sys::Win32::Devices::Display::{
        GetDisplayConfigBufferSizes, QueryDisplayConfig, DISPLAYCONFIG_MODE_INFO,
        DISPLAYCONFIG_PATH_INFO, QDC_ONLY_ACTIVE_PATHS,
    };
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};

    use super::{built_in_orientation, magnetic_accuracy, proximity_range_cm, report_interval_ms};

    // The names this file keeps for the display configuration are Windows' own.
    const _: () = {
        use super::display_config as ours;
        use windows_sys::Win32::Devices::Display as sys;
        assert!(ours::OUTPUT_TECHNOLOGY_INTERNAL == sys::DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL);
        assert!(
            ours::OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                == sys::DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
        );
        assert!(
            ours::OUTPUT_TECHNOLOGY_UDI_EMBEDDED
                == sys::DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
        );
        assert!(ours::ROTATION_IDENTITY == sys::DISPLAYCONFIG_ROTATION_IDENTITY);
        assert!(ours::ROTATION_ROTATE90 == sys::DISPLAYCONFIG_ROTATION_ROTATE90);
        assert!(ours::ROTATION_ROTATE180 == sys::DISPLAYCONFIG_ROTATION_ROTATE180);
        assert!(ours::ROTATION_ROTATE270 == sys::DISPLAYCONFIG_ROTATION_ROTATE270);
    };

    /// Each active display path's output technology and rotation.
    fn display_paths() -> Result<Vec<(i32, i32)>, String> {
        // The configuration can change between asking for the sizes and reading it.
        for _ in 0..3 {
            let mut path_count = 0u32;
            let mut mode_count = 0u32;
            // SAFETY: both counts are valid out pointers.
            let status = unsafe {
                GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
            };
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "could not size the display configuration (error {status})"
                ));
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
            // SAFETY: the arrays hold the counts passed with them; no topology is asked for
            // with QDC_ONLY_ACTIVE_PATHS.
            let status = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut path_count,
                    paths.as_mut_ptr(),
                    &mut mode_count,
                    modes.as_mut_ptr(),
                    std::ptr::null_mut(),
                )
            };
            if status == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "could not read the display configuration (error {status})"
                ));
            }
            paths.truncate(path_count as usize);
            return Ok(paths
                .iter()
                .map(|path| (path.targetInfo.outputTechnology, path.targetInfo.rotation))
                .collect());
        }
        Err("the display configuration kept changing while it was read".into())
    }

    /// Where a sensor's handler hands its readings, until the sensor stops. Emptied before
    /// the handler is removed, so a reading Windows delivers while it is being removed goes
    /// nowhere.
    type Shared = Arc<Mutex<Option<ReadingSink>>>;

    fn give(shared: &Shared, reading: HostReading) {
        let sink = shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sink) = sink.as_ref() {
            sink(reading);
        }
    }

    /// What the subsystem needs of each kind of Windows sensor.
    trait WindowsSensor: Sized + 'static {
        fn open() -> WinResult<Self>;
        fn minimum_ms(&self) -> WinResult<u32>;
        fn set_report_ms(&self, ms: u32) -> WinResult<()>;
        fn attach(&self, shared: Shared) -> WinResult<i64>;
        fn detach(&self, token: i64) -> WinResult<()>;

        /// The largest value the sensor gives, in the sensor port's units, when Windows says.
        fn max_range(&self) -> Option<f32> {
            None
        }

        /// Gives the sensor's reading now, once, as it starts. The guest expects a sensor that
        /// reports on change to report its value when it is turned on, and Windows raises
        /// `ReadingChanged` only on the next change. A sensor that reports continuously gives
        /// its next reading at once anyway, and does nothing here.
        fn give_current(&self, shared: &Shared) {
            let _ = shared;
        }
    }

    /// A sensor found by its device selector (`GetDeviceSelector`), which Windows offers for
    /// sensors that have no default: the first one present. The search answers from the
    /// device database and is waited for on its completion, not polled.
    fn first_device(
        selector: WinResult<windows::core::HSTRING>,
    ) -> WinResult<windows::core::HSTRING> {
        let devices = DeviceInformation::FindAllAsyncAqsFilter(&selector?)?.join()?;
        if devices.Size()? == 0 {
            return Err(WinError::empty());
        }
        devices.GetAt(0)?.Id()
    }

    impl WindowsSensor for Magnetometer {
        fn open() -> WinResult<Self> {
            Magnetometer::GetDefault()
        }

        fn minimum_ms(&self) -> WinResult<u32> {
            self.MinimumReportInterval()
        }

        fn set_report_ms(&self, ms: u32) -> WinResult<()> {
            self.SetReportInterval(ms)
        }

        fn attach(&self, shared: Shared) -> WinResult<i64> {
            type Handler = TypedEventHandler<Magnetometer, MagnetometerReadingChangedEventArgs>;
            let handler = Handler::new(move |_, args| {
                if let Some(args) = args.as_ref() {
                    let reading = args.Reading()?;
                    let accuracy = reading.DirectionalAccuracy().map(|a| a.0).unwrap_or(0);
                    // Microtesla, on the same axes as the accelerometer's.
                    let field = HostReading::MagneticField {
                        x: f64::from(reading.MagneticFieldX()?),
                        y: f64::from(reading.MagneticFieldY()?),
                        z: f64::from(reading.MagneticFieldZ()?),
                        accuracy: magnetic_accuracy(accuracy),
                    };
                    give(&shared, field);
                }
                Ok(())
            });
            self.ReadingChanged(&handler)
        }

        fn detach(&self, token: i64) -> WinResult<()> {
            self.RemoveReadingChanged(token)
        }
    }

    impl WindowsSensor for Barometer {
        fn open() -> WinResult<Self> {
            Barometer::GetDefault()
        }

        fn minimum_ms(&self) -> WinResult<u32> {
            self.MinimumReportInterval()
        }

        fn set_report_ms(&self, ms: u32) -> WinResult<()> {
            self.SetReportInterval(ms)
        }

        fn attach(&self, shared: Shared) -> WinResult<i64> {
            type Handler = TypedEventHandler<Barometer, BarometerReadingChangedEventArgs>;
            let handler = Handler::new(move |_, args| {
                if let Some(args) = args.as_ref() {
                    let hpa = args.Reading()?.StationPressureInHectopascals()?;
                    give(&shared, HostReading::Pressure { hpa });
                }
                Ok(())
            });
            self.ReadingChanged(&handler)
        }

        fn detach(&self, token: i64) -> WinResult<()> {
            self.RemoveReadingChanged(token)
        }
    }

    /// A proximity reading in centimetres, for a sensor whose far reading is `far_cm`.
    fn proximity(reading: &ProximitySensorReading, far_cm: f32) -> WinResult<HostReading> {
        let detected = reading.IsDetected()?;
        let distance_mm = reading.DistanceInMillimeters().and_then(|d| d.Value()).ok();
        Ok(HostReading::Proximity {
            cm: proximity_cm(detected, distance_mm, far_cm),
        })
    }

    impl WindowsSensor for ProximitySensor {
        fn open() -> WinResult<Self> {
            ProximitySensor::FromId(&first_device(ProximitySensor::GetDeviceSelector())?)
        }

        /// Windows reports a proximity sensor on each change, at no rate it lets a program set.
        fn minimum_ms(&self) -> WinResult<u32> {
            Ok(0)
        }

        fn set_report_ms(&self, _ms: u32) -> WinResult<()> {
            Ok(())
        }

        fn attach(&self, shared: Shared) -> WinResult<i64> {
            type Handler =
                TypedEventHandler<ProximitySensor, ProximitySensorReadingChangedEventArgs>;
            let far_cm = self.max_range().unwrap_or(crate::sensors::PROXIMITY_FAR_CM);
            let handler = Handler::new(move |_, args| {
                if let Some(args) = args.as_ref() {
                    give(&shared, proximity(&args.Reading()?, far_cm)?);
                }
                Ok(())
            });
            self.ReadingChanged(&handler)
        }

        fn detach(&self, token: i64) -> WinResult<()> {
            self.RemoveReadingChanged(token)
        }

        fn max_range(&self) -> Option<f32> {
            let max_mm = self.MaxDistanceInMillimeters().and_then(|d| d.Value()).ok();
            Some(proximity_range_cm(max_mm))
        }

        fn give_current(&self, shared: &Shared) {
            let far_cm = self.max_range().unwrap_or(crate::sensors::PROXIMITY_FAR_CM);
            if let Ok(reading) = self.GetCurrentReading().and_then(|r| proximity(&r, far_cm)) {
                give(shared, reading);
            }
        }
    }

    impl WindowsSensor for HingeAngleSensor {
        fn open() -> WinResult<Self> {
            HingeAngleSensor::GetDefaultAsync()?.join()
        }

        /// Windows reports a hinge on each change past its threshold, at no rate it lets a
        /// program set.
        fn minimum_ms(&self) -> WinResult<u32> {
            Ok(0)
        }

        fn set_report_ms(&self, _ms: u32) -> WinResult<()> {
            Ok(())
        }

        fn attach(&self, shared: Shared) -> WinResult<i64> {
            type Handler =
                TypedEventHandler<HingeAngleSensor, HingeAngleSensorReadingChangedEventArgs>;
            let handler = Handler::new(move |_, args| {
                if let Some(args) = args.as_ref() {
                    let degrees = args.Reading()?.AngleInDegrees()?;
                    give(&shared, HostReading::HingeAngle { degrees });
                }
                Ok(())
            });
            self.ReadingChanged(&handler)
        }

        fn detach(&self, token: i64) -> WinResult<()> {
            self.RemoveReadingChanged(token)
        }

        fn give_current(&self, shared: &Shared) {
            let current = self.GetCurrentReadingAsync().and_then(|op| op.join());
            if let Ok(degrees) = current.and_then(|reading| reading.AngleInDegrees()) {
                give(shared, HostReading::HingeAngle { degrees });
            }
        }
    }

    impl WindowsSensor for Accelerometer {
        fn open() -> WinResult<Self> {
            Accelerometer::GetDefault()
        }

        fn minimum_ms(&self) -> WinResult<u32> {
            self.MinimumReportInterval()
        }

        fn set_report_ms(&self, ms: u32) -> WinResult<()> {
            self.SetReportInterval(ms)
        }

        fn attach(&self, shared: Shared) -> WinResult<i64> {
            type Handler = TypedEventHandler<Accelerometer, AccelerometerReadingChangedEventArgs>;
            let handler = Handler::new(move |_, args| {
                if let Some(args) = args.as_ref() {
                    let reading = args.Reading()?;
                    let acceleration = HostReading::Acceleration {
                        x: reading.AccelerationX()?,
                        y: reading.AccelerationY()?,
                        z: reading.AccelerationZ()?,
                    };
                    give(&shared, acceleration);
                }
                Ok(())
            });
            self.ReadingChanged(&handler)
        }

        fn detach(&self, token: i64) -> WinResult<()> {
            self.RemoveReadingChanged(token)
        }
    }

    impl WindowsSensor for Gyrometer {
        fn open() -> WinResult<Self> {
            Gyrometer::GetDefault()
        }

        fn minimum_ms(&self) -> WinResult<u32> {
            self.MinimumReportInterval()
        }

        fn set_report_ms(&self, ms: u32) -> WinResult<()> {
            self.SetReportInterval(ms)
        }

        fn attach(&self, shared: Shared) -> WinResult<i64> {
            type Handler = TypedEventHandler<Gyrometer, GyrometerReadingChangedEventArgs>;
            let handler = Handler::new(move |_, args| {
                if let Some(args) = args.as_ref() {
                    let reading = args.Reading()?;
                    let rotation = HostReading::AngularVelocity {
                        x: reading.AngularVelocityX()?,
                        y: reading.AngularVelocityY()?,
                        z: reading.AngularVelocityZ()?,
                    };
                    give(&shared, rotation);
                }
                Ok(())
            });
            self.ReadingChanged(&handler)
        }

        fn detach(&self, token: i64) -> WinResult<()> {
            self.RemoveReadingChanged(token)
        }
    }

    impl WindowsSensor for OrientationSensor {
        fn open() -> WinResult<Self> {
            OrientationSensor::GetDefault()
        }

        fn minimum_ms(&self) -> WinResult<u32> {
            self.MinimumReportInterval()
        }

        fn set_report_ms(&self, ms: u32) -> WinResult<()> {
            self.SetReportInterval(ms)
        }

        fn attach(&self, shared: Shared) -> WinResult<i64> {
            type Handler =
                TypedEventHandler<OrientationSensor, OrientationSensorReadingChangedEventArgs>;
            let handler = Handler::new(move |_, args| {
                if let Some(args) = args.as_ref() {
                    let quaternion = args.Reading()?.Quaternion()?;
                    let orientation = HostReading::Orientation {
                        w: f64::from(quaternion.W()?),
                        x: f64::from(quaternion.X()?),
                        y: f64::from(quaternion.Y()?),
                        z: f64::from(quaternion.Z()?),
                    };
                    give(&shared, orientation);
                }
                Ok(())
            });
            self.ReadingChanged(&handler)
        }

        fn detach(&self, token: i64) -> WinResult<()> {
            self.RemoveReadingChanged(token)
        }
    }

    impl WindowsSensor for LightSensor {
        fn open() -> WinResult<Self> {
            LightSensor::GetDefault()
        }

        fn minimum_ms(&self) -> WinResult<u32> {
            self.MinimumReportInterval()
        }

        fn set_report_ms(&self, ms: u32) -> WinResult<()> {
            self.SetReportInterval(ms)
        }

        fn attach(&self, shared: Shared) -> WinResult<i64> {
            type Handler = TypedEventHandler<LightSensor, LightSensorReadingChangedEventArgs>;
            let handler = Handler::new(move |_, args| {
                if let Some(args) = args.as_ref() {
                    let lux = f64::from(args.Reading()?.IlluminanceInLux()?);
                    give(&shared, HostReading::Illuminance { lux });
                }
                Ok(())
            });
            self.ReadingChanged(&handler)
        }

        fn detach(&self, token: i64) -> WinResult<()> {
            self.RemoveReadingChanged(token)
        }
    }

    /// A Windows sensor while its handler is attached.
    struct Running<S: WindowsSensor> {
        sensor: S,
        token: i64,
        minimum_ms: u32,
        shared: Shared,
    }

    // SAFETY: the sensor classes of Windows.Devices.Sensors are agile, so they may be used
    // and released on any thread; the rest of the fields are Send.
    unsafe impl<S: WindowsSensor> Send for Running<S> {}

    impl<S: WindowsSensor> RunningSensor for Running<S> {
        fn set_interval(&mut self, interval: Duration) -> Result<(), String> {
            let ms = report_interval_ms(interval, self.minimum_ms);
            self.sensor.set_report_ms(ms).map_err(|e| e.to_string())
        }
    }

    impl<S: WindowsSensor> Drop for Running<S> {
        fn drop(&mut self) {
            *self.shared.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let _ = self.sensor.detach(self.token);
            // 0 gives the sensor back its default rate, and lets Windows power it down.
            let _ = self.sensor.set_report_ms(0);
        }
    }

    /// Makes sure this thread can use Windows Runtime objects. Calling it again is harmless.
    fn com() {
        // SAFETY: joins this thread to the multithreaded apartment, which it keeps for its
        // life; a thread already in one is left as it is.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    }

    fn describe<S: WindowsSensor>(kind: SensorKind, vendor: &str) -> Option<HostSensorInfo> {
        let sensor = S::open().ok()?;
        let minimum_ms = sensor.minimum_ms().unwrap_or(16);
        Some(HostSensorInfo {
            kind,
            name: format!("Host {}", kind.name()),
            vendor: vendor.into(),
            min_interval: Duration::from_millis(u64::from(minimum_ms)),
            max_range: sensor.max_range(),
        })
    }

    fn start<S: WindowsSensor>(
        kind: SensorKind,
        interval: Duration,
        sink: ReadingSink,
    ) -> Result<Box<dyn RunningSensor>, String> {
        let name = kind.name();
        let sensor = match S::open() {
            Ok(sensor) => sensor,
            Err(e) => return Err(format!("this computer's {name} is gone: {e}")),
        };
        let minimum_ms = sensor.minimum_ms().unwrap_or(16);
        let ms = report_interval_ms(interval, minimum_ms);
        if let Err(e) = sensor.set_report_ms(ms) {
            return Err(format!("the {name} did not take a rate of {ms} ms: {e}"));
        }
        let shared: Shared = Arc::new(Mutex::new(Some(sink)));
        let token = match sensor.attach(Arc::clone(&shared)) {
            Ok(token) => token,
            Err(e) => {
                let _ = sensor.set_report_ms(0);
                return Err(format!("the {name} gives no readings: {e}"));
            }
        };
        sensor.give_current(&shared);
        Ok(Box::new(Running {
            sensor,
            token,
            minimum_ms,
            shared,
        }))
    }

    /// How the built-in panel is turned now. A configuration that cannot be read counts as
    /// not turned: the readings still go out, on the device's own axes.
    fn built_in_now() -> crate::sensors::ScreenOrientation {
        display_paths()
            .map(|paths| built_in_orientation(&paths))
            .unwrap_or_default()
    }

    /// Where the sensor port follows the screen's orientation, shared with the window that
    /// hears Windows announce a display change. Clones share it. It reads the display
    /// configuration only when the port starts following and when [`ScreenWatch::display_changed`]
    /// is called, never per reading.
    #[derive(Debug, Default, Clone)]
    pub struct ScreenWatch(Arc<Mutex<Option<ScreenOrientationCell>>>);

    impl ScreenWatch {
        /// Windows announced a display change, or the window that hears of them has just
        /// been made: the built-in panel's rotation is read once and given to the port, when
        /// it follows the screen. Nothing is read before it does.
        pub fn display_changed(&self) {
            let cell = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cell) = cell.as_ref() {
                cell.set(built_in_now());
            }
        }

        /// The port starts following the screen through `cell`: it is told the rotation now.
        /// Read under the lock, so a change announced meanwhile is not overwritten by an older
        /// read.
        fn follow(&self, cell: ScreenOrientationCell) {
            let mut followed = self.0.lock().unwrap_or_else(|e| e.into_inner());
            cell.set(built_in_now());
            *followed = Some(cell);
        }
    }

    /// The computer's default sensors, opened when the guest asks for them, and the watch
    /// the screen's orientation is followed through.
    #[derive(Debug, Default, Clone)]
    pub struct WindowsSensors {
        screen: ScreenWatch,
        vendor: &'static str,
        /// Whether the watch hears display changes with a window of its own.
        hears: bool,
    }

    impl WindowsSensors {
        /// The sensors, following the screen through `screen`, which the window that hears of
        /// display changes also holds. The guest is told `vendor` made each of them.
        pub fn new(screen: ScreenWatch, vendor: &'static str) -> WindowsSensors {
            WindowsSensors {
                screen,
                vendor,
                hears: false,
            }
        }

        /// The sensors, for a process that has no window that hears of display changes: once
        /// the guest first follows the screen, a thread of its own has a hidden window that
        /// hears them ([`hear_display_changes`]).
        pub fn hearing_display_changes(vendor: &'static str) -> WindowsSensors {
            WindowsSensors {
                screen: ScreenWatch::default(),
                vendor,
                hears: true,
            }
        }
    }

    /// Has `screen` told of each display change, from a hidden window on a thread of its own,
    /// for as long as the process runs. Windows sends `WM_DISPLAYCHANGE` to every top-level
    /// window, shown or not, and to no window that is only for messages, so this one is
    /// top-level and never shown.
    fn hear_display_changes(screen: ScreenWatch) -> Result<(), String> {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetWindowLongPtrW,
            RegisterClassW, SetWindowLongPtrW, GWLP_USERDATA, MSG, WM_DISPLAYCHANGE, WNDCLASSW,
            WS_OVERLAPPED,
        };

        unsafe extern "system" fn heard(
            window: windows_sys::Win32::Foundation::HWND,
            message: u32,
            wparam: usize,
            lparam: isize,
        ) -> isize {
            if message == WM_DISPLAYCHANGE {
                // SAFETY: the window's data is the watch the thread below leaked for it.
                let screen =
                    unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const ScreenWatch;
                // SAFETY: as above; it lives as long as the process.
                if let Some(screen) = unsafe { screen.as_ref() } {
                    screen.display_changed();
                }
            }
            // SAFETY: what is not handled goes on as Windows would have it.
            unsafe { DefWindowProcW(window, message, wparam, lparam) }
        }

        let (made, came) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("display changes".into())
            .spawn(move || {
                let name: Vec<u16> = "dsx display changes\0".encode_utf16().collect();
                // SAFETY: this program's own module.
                let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
                let class = WNDCLASSW {
                    lpfnWndProc: Some(heard),
                    hInstance: instance,
                    lpszClassName: name.as_ptr(),
                    // SAFETY: the rest of the class is zeros, which Windows takes.
                    ..unsafe { std::mem::zeroed() }
                };
                // SAFETY: the class names a procedure and a name that outlive it.
                unsafe { RegisterClassW(&class) };
                // SAFETY: a window of that class, never shown.
                let window = unsafe {
                    CreateWindowExW(
                        0,
                        name.as_ptr(),
                        name.as_ptr(),
                        WS_OVERLAPPED,
                        0,
                        0,
                        0,
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        instance,
                        std::ptr::null(),
                    )
                };
                if window.is_null() {
                    let _ = made.send(Err(std::io::Error::last_os_error().to_string()));
                    return;
                }
                let screen: &'static ScreenWatch = Box::leak(Box::new(screen));
                // SAFETY: the window is this thread's, and the watch lives as long as it.
                unsafe {
                    SetWindowLongPtrW(window, GWLP_USERDATA, std::ptr::from_ref(screen) as isize)
                };
                // What changed before the window was there is read now.
                screen.display_changed();
                let _ = made.send(Ok(()));
                // SAFETY: an empty message for the loop to fill.
                let mut message: MSG = unsafe { std::mem::zeroed() };
                // SAFETY: the message is this thread's.
                while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
                    // SAFETY: a message the loop was given.
                    unsafe { DispatchMessageW(&message) };
                }
            })
            .map_err(|why| format!("no thread to hear display changes: {why}"))?;
        came.recv()
            .map_err(|_| "the thread to hear display changes ended".to_string())?
    }

    impl HostSensors for WindowsSensors {
        fn available(&self) -> Vec<HostSensorInfo> {
            com();
            SensorKind::ALL
                .into_iter()
                .filter_map(|kind| match kind {
                    SensorKind::Accelerometer => describe::<Accelerometer>(kind, self.vendor),
                    SensorKind::Gyroscope => describe::<Gyrometer>(kind, self.vendor),
                    SensorKind::RotationVector => describe::<OrientationSensor>(kind, self.vendor),
                    SensorKind::Light => describe::<LightSensor>(kind, self.vendor),
                    SensorKind::MagneticField => describe::<Magnetometer>(kind, self.vendor),
                    SensorKind::Pressure => describe::<Barometer>(kind, self.vendor),
                    SensorKind::Proximity => describe::<ProximitySensor>(kind, self.vendor),
                    SensorKind::HingeAngle => describe::<HingeAngleSensor>(kind, self.vendor),
                })
                .collect()
        }

        fn start(
            &self,
            kind: SensorKind,
            interval: Duration,
            sink: ReadingSink,
        ) -> Result<Box<dyn RunningSensor>, String> {
            com();
            match kind {
                SensorKind::Accelerometer => start::<Accelerometer>(kind, interval, sink),
                SensorKind::Gyroscope => start::<Gyrometer>(kind, interval, sink),
                SensorKind::RotationVector => start::<OrientationSensor>(kind, interval, sink),
                SensorKind::Light => start::<LightSensor>(kind, interval, sink),
                SensorKind::MagneticField => start::<Magnetometer>(kind, interval, sink),
                SensorKind::Pressure => start::<Barometer>(kind, interval, sink),
                SensorKind::Proximity => start::<ProximitySensor>(kind, interval, sink),
                SensorKind::HingeAngle => start::<HingeAngleSensor>(kind, interval, sink),
            }
        }

        /// The built-in panel's rotation, now and on each display change the watch is told
        /// of.
        fn follow_screen(&self, screen: ScreenOrientationCell) {
            self.screen.follow(screen);
            if self.hears {
                static HEARD: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
                if let Err(why) = HEARD.get_or_init(|| hear_display_changes(self.screen.clone())) {
                    // The readings still go out, turned as the screen was when they began.
                    eprintln!("sensors: display changes are not heard: {why}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::display_config::*;
    use super::{built_in_orientation, magnetic_accuracy, proximity_range_cm, report_interval_ms};
    use crate::sensors::ScreenOrientation;
    use crate::sensors::{MagneticAccuracy, PROXIMITY_FAR_CM};

    #[test]
    fn fr26_the_report_interval_is_never_shorter_than_the_sensor_gives() {
        assert_eq!(report_interval_ms(Duration::from_millis(5), 16), 16);
        assert_eq!(report_interval_ms(Duration::from_millis(50), 16), 50);
        // 0 would ask Windows for the sensor's default rate, not the fastest.
        assert_eq!(report_interval_ms(Duration::ZERO, 0), 1);
        let forever = Duration::from_secs(u64::MAX);
        assert_eq!(report_interval_ms(forever, 0), u32::MAX);
    }

    #[test]
    fn fr26_the_screen_orientation_is_the_built_in_panels_rotation() {
        // DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL: a monitor on a DisplayPort cable.
        let external = (10, ROTATION_ROTATE180);
        for (rotation, wanted) in [
            (ROTATION_IDENTITY, ScreenOrientation::Deg0),
            // Portrait on a landscape panel: the device turned a quarter clockwise.
            (ROTATION_ROTATE90, ScreenOrientation::Deg90),
            (ROTATION_ROTATE180, ScreenOrientation::Deg180),
            (ROTATION_ROTATE270, ScreenOrientation::Deg270),
        ] {
            for technology in [
                OUTPUT_TECHNOLOGY_INTERNAL,
                OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
                OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
            ] {
                // An external monitor turned its own way does not count, before or after.
                let paths = [external, (technology, rotation), external];
                assert_eq!(
                    built_in_orientation(&paths),
                    wanted,
                    "{technology} {rotation}"
                );
            }
        }
        // A desktop, or a laptop closed on an external monitor: nothing the device carries turns.
        assert_eq!(built_in_orientation(&[external]), ScreenOrientation::Deg0);
        assert_eq!(built_in_orientation(&[]), ScreenOrientation::Deg0);
        // A rotation a later Windows might add reads as not turned.
        let unknown = [(OUTPUT_TECHNOLOGY_INTERNAL, 9)];
        assert_eq!(built_in_orientation(&unknown), ScreenOrientation::Deg0);
    }

    #[test]
    fn fr26_following_the_screen_orientation_never_fails() {
        use super::{ScreenWatch, WindowsSensors};
        use crate::sensors::{HostSensors, ScreenOrientationCell};

        // A build machine has no built-in panel, or one that is not turned; either answers, as
        // the port starts and on a display change.
        let watch = ScreenWatch::default();
        // A change announced before the port follows reads nothing and fails nothing.
        watch.display_changed();
        let screen = ScreenOrientationCell::default();
        WindowsSensors::new(watch.clone(), "Host").follow_screen(screen.clone());
        let started = screen.get();
        watch.display_changed();
        // Nothing turned between the two reads.
        assert_eq!(screen.get(), started);
    }

    #[test]
    fn fr26_listing_the_sensors_never_fails_and_names_each_kind_once() {
        use super::WindowsSensors;
        use crate::sensors::HostSensors;

        // A build machine usually has no sensors, and then the list is empty.
        let listed = WindowsSensors::default().available();
        for (i, sensor) in listed.iter().enumerate() {
            assert!(listed[..i].iter().all(|other| other.kind != sensor.kind));
        }
    }

    #[test]
    fn fr26_a_sensor_the_computer_lacks_does_not_start() {
        use std::sync::Arc;

        use super::WindowsSensors;
        use crate::sensors::{HostReading, HostSensors, ReadingSink, SensorKind};

        let listed = WindowsSensors::default().available();
        for kind in SensorKind::ALL {
            if listed.iter().any(|sensor| sensor.kind == kind) {
                continue;
            }
            let interval = Duration::from_millis(20);
            let sink: ReadingSink = Arc::new(|_: HostReading| {});
            let started = WindowsSensors::default().start(kind, interval, sink);
            assert!(started.is_err(), "the {} started", kind.name());
        }
    }

    #[test]
    fn fr26_the_magnetometers_calibration_is_the_ports_sensor_status() {
        // MagnetometerAccuracy: Unknown, Unreliable, Approximate, High.
        assert_eq!(magnetic_accuracy(0), MagneticAccuracy::High);
        assert_eq!(magnetic_accuracy(1), MagneticAccuracy::Unreliable);
        assert_eq!(magnetic_accuracy(2), MagneticAccuracy::Medium);
        assert_eq!(magnetic_accuracy(3), MagneticAccuracy::High);
        assert_eq!(MagneticAccuracy::Unreliable.to_guest(), 0.0);
        assert_eq!(MagneticAccuracy::High.to_guest(), 3.0);
    }

    #[test]
    fn fr26_a_proximity_sensors_range_is_in_centimetres() {
        assert_eq!(proximity_range_cm(Some(100)), 10.0);
        // A sensor that does not say how far it sees, or says 0, has the usual far reading.
        assert_eq!(proximity_range_cm(None), PROXIMITY_FAR_CM);
        assert_eq!(proximity_range_cm(Some(0)), PROXIMITY_FAR_CM);
    }
}
