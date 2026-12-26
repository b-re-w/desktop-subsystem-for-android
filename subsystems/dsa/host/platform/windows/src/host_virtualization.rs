//! The reading of what keeps the hypervisor off ([`dsx_setup::virtualization`]) that the service
//! takes at its start, when Android cannot run, and who waits for it.

use dsa_host_core::host_virtualization::HostVirtualization;
pub use dsx_setup::virtualization::read;

/// What waits for the reading the service takes at its start.
type Waiting = Box<dyn FnOnce(HostVirtualization) + Send>;

/// The reading the service took at its start, or whoever waits for it.
static AT_START: std::sync::Mutex<Result<HostVirtualization, Vec<Waiting>>> =
    std::sync::Mutex::new(Err(Vec::new()));

fn give(reading: HostVirtualization) {
    let mut at_start = AT_START.lock().unwrap_or_else(|e| e.into_inner());
    let waiting = std::mem::replace(&mut *at_start, Ok(reading));
    drop(at_start);
    for tell in waiting.err().into_iter().flatten() {
        tell(reading);
    }
}

/// Reads the host's virtualization on a thread of its own, for [`when_read`]: the service does
/// not wait for WMI while it starts.
pub fn read_in_background() {
    if let Err(why) = std::thread::Builder::new()
        .name("dsa-virtualization".into())
        .spawn(|| {
            give(read());
        })
    {
        eprintln!("virtualization: cannot read what keeps the hypervisor off: {why}");
        give(HostVirtualization::unknown());
    }
}

/// Has `tell` called once with the reading [`read_in_background`] takes, as it finishes, or at
/// once when it has.
pub fn when_read(tell: impl FnOnce(HostVirtualization) + Send + 'static) {
    let mut at_start = AT_START.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *at_start {
        Ok(reading) => {
            let reading = *reading;
            drop(at_start);
            tell(reading);
        }
        Err(waiting) => waiting.push(Box::new(tell)),
    }
}
