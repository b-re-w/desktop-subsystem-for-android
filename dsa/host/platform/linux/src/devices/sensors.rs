//! The computer's sensors for the apps in Android: the Linux sensors of the shared device
//! layer ([`LinuxSensors`]), with the IIO buffers DSA's service sets up and lends
//! ([`super::iio_buffer`]).

pub use dsx_hal::sensors::host::*;

use super::iio_buffer::{ServiceLender, LENDER_SOCKET};

/// The computer's sensors, with the buffers the service lends at its socket.
pub fn linux_sensors() -> LinuxSensors {
    LinuxSensors::new(Box::new(ServiceLender::new(LENDER_SOCKET)))
}
