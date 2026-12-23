//! The Windows volume that holds the user's Android data, watched while Android runs.

use std::io;
use std::path::Path;

use dsa_host_core::host_volume::{volume_moved, HostVolume, VolumeChanged};
use dsa_host_windows_base::folder_access::wide;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

/// A handle the watch thread owns and closes.
struct Owned(HANDLE);

// SAFETY: a kernel handle may be used and closed from any thread; only one thread holds it.
unsafe impl Send for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: a handle this owns, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Watches the volume that holds the user's data while Android runs, and calls the session's
/// `changed` when the OS says a file on it was made, removed or changed size and the volume
/// changed by enough to matter since the last call (`host_volume::volume_moved`). Windows has no
/// notification of a volume's free space itself; a change to its files is what moves it, and
/// `ReadDirectoryChangesW` over the whole volume reports each one. The thread waits on that
/// notification and on its stop event, and wakes for nothing else: while nothing on the volume
/// changes, nothing runs, whatever Android does. Dropping the watch stops the thread.
///
/// What it costs: the thread wakes for file changes anywhere on the volume (a build on the same
/// drive wakes it often). Each wake takes a whole buffer of records, however many changes it
/// holds, and costs one `GetDiskFreeSpaceExW`; the records are not read. The session wakes only
/// when the volume changed by enough. Only the changes that move free space are asked for: a file
/// made or removed, and a size change; a folder made or removed moves nothing by itself (removing
/// a full one reports each file in it).
///
/// No narrower event gives the fact. Windows has no notification of a volume's free space.
/// Device and volume notifications (`RegisterDeviceNotification`, `GUID_IO_VOLUME_*`) report
/// mounts, locks and dismounts. The change journal (`FSCTL_READ_USN_JOURNAL` with
/// `BytesToWaitFor`) batches by bytes of records, not of data, so one large file can stay unseen,
/// and it is per volume and wakes for the same changes. WMI's `Win32_LogicalDisk` events are
/// polled by WMI (`WITHIN`), and the low disk space warnings fire only at fixed thresholds. A
/// host program that keeps a file open while it grows is reported only when NTFS updates its
/// entry (when it closes); a write of Android's own is refused for want of room when there is
/// none all the same, as the guest's kernel asks the host for each.
pub struct VolumeWatch {
    stop: Owned,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl VolumeWatch {
    /// Starts watching the volume that holds `folder`. When it returns, the watch has read the
    /// volume's free space and the OS records every change to the volume's files for it, so a
    /// change made after it returns is measured against the free space at the start.
    pub fn start(folder: &Path, changed: VolumeChanged) -> Result<VolumeWatch, String> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, GetVolumePathNameW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
            FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            OPEN_EXISTING,
        };
        use windows_sys::Win32::System::Threading::CreateEventW;
        let path = wide(folder);
        let mut root = vec![0u16; 1024];
        // SAFETY: a NUL-terminated path and a buffer of the length given.
        if unsafe { GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
            return Err(format!(
                "finding the volume that holds {}: {}",
                folder.display(),
                io::Error::last_os_error()
            ));
        }
        let end = root.iter().position(|&c| c == 0).unwrap_or(root.len());
        let root_name = String::from_utf16_lossy(&root[..end]);
        root.truncate(end);
        root.push(0);
        // SAFETY: a NUL-terminated path; the handle is checked below.
        let directory = unsafe {
            CreateFileW(
                root.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        };
        if directory == INVALID_HANDLE_VALUE {
            return Err(format!(
                "opening {root_name} to watch it: {}",
                io::Error::last_os_error()
            ));
        }
        let directory = Owned(directory);
        // Manual reset: the stop stays signalled once set.
        // SAFETY: no name and no security attributes.
        let stop = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if stop.is_null() {
            return Err(format!("a stop event: {}", io::Error::last_os_error()));
        }
        let stop = Owned(stop);
        // SAFETY: auto reset, unnamed.
        let done = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if done.is_null() {
            return Err(format!(
                "a notification event: {}",
                io::Error::last_os_error()
            ));
        }
        let done = Owned(done);
        let stop_raw = Owned(duplicate(stop.0)?);
        let folder = folder.to_path_buf();
        let (ready, started) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("dsa-volume-watch".into())
            .spawn(move || {
                watch(
                    directory, done, stop_raw, &folder, &root_name, changed, ready,
                )
            })
            .map_err(|e| format!("starting the volume watch: {e}"))?;
        // The thread says when the OS records the volume's changes for it and it has read the
        // free space they are measured from, so a change made once this returns is never missed.
        match started.recv() {
            Ok(Ok(())) => Ok(VolumeWatch {
                stop,
                thread: Some(thread),
            }),
            Ok(Err(why)) => {
                let _ = thread.join();
                Err(why)
            }
            Err(_) => {
                let _ = thread.join();
                Err("the volume watch ended before it started".into())
            }
        }
    }
}

impl Drop for VolumeWatch {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Threading::SetEvent;
        // SAFETY: an event this owns.
        unsafe { SetEvent(self.stop.0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A second handle to `handle`, for the watch thread to own.
fn duplicate(handle: HANDLE) -> Result<HANDLE, String> {
    use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut copy: HANDLE = std::ptr::null_mut();
    // SAFETY: this process's own handle, duplicated within it.
    let ok = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            handle,
            GetCurrentProcess(),
            &mut copy,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 {
        return Err(format!(
            "duplicating a handle: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(copy)
}

/// The watch thread: one `ReadDirectoryChangesW` at a time over the whole volume, waited for
/// together with the stop event. It answers `ready` once the first one is issued (from then on
/// the OS records every change for the directory handle, also between calls) and the free space
/// is read, or with why the volume cannot be watched.
fn watch(
    directory: Owned,
    done: Owned,
    stop: Owned,
    folder: &Path,
    root: &str,
    changed: VolumeChanged,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) {
    use windows_sys::Win32::Foundation::{ERROR_NOTIFY_ENUM_DIR, WAIT_OBJECT_0};
    use windows_sys::Win32::Storage::FileSystem::{
        ReadDirectoryChangesW, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_SIZE,
    };
    use windows_sys::Win32::System::Threading::{WaitForMultipleObjects, INFINITE};
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    // What the records say is not read, only that there were some: a small buffer, which
    // overflows into "something changed" (zero bytes) rather than growing.
    let mut buffer = vec![0u32; 1024];
    let mut ready = Some(ready);
    let mut last = None;
    loop {
        // SAFETY: OVERLAPPED is plain data; zero is its initial state.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = done.0;
        // SAFETY: an open directory, a buffer and an OVERLAPPED that outlive the operation,
        // which is waited for, or cancelled and waited for, before either is touched again.
        let issued = unsafe {
            ReadDirectoryChangesW(
                directory.0,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 4) as u32,
                1,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE,
                std::ptr::null_mut(),
                &mut overlapped,
                None,
            )
        };
        if issued == 0 {
            let error = io::Error::last_os_error();
            match ready.take() {
                Some(ready) => {
                    let _ = ready.send(Err(format!("watching the volume {root}: {error}")));
                }
                None => eprintln!(
                    "disk: the volume {root} cannot be watched, so Android sees a \
                     change of its free space only at its own look, once a minute: {error}"
                ),
            }
            return;
        }
        // The first read is issued: a change from now on is recorded, so the free space it is
        // measured from is read now, after the issue, and the start is told.
        if let Some(ready) = ready.take() {
            last = volume(folder).ok();
            let _ = ready.send(Ok(()));
        }
        let events = [done.0, stop.0];
        // SAFETY: two valid events.
        let woke = unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE) };
        let mut returned = 0u32;
        if woke != WAIT_OBJECT_0 {
            // Stopped (or the wait failed): the operation is cancelled and waited for, so the
            // buffer and the OVERLAPPED are free.
            // SAFETY: as above.
            unsafe {
                CancelIoEx(directory.0, &overlapped);
                GetOverlappedResult(directory.0, &overlapped, &mut returned, 1);
            }
            return;
        }
        // SAFETY: the operation has completed.
        if unsafe { GetOverlappedResult(directory.0, &overlapped, &mut returned, 0) } == 0 {
            let error = io::Error::last_os_error();
            // Too many changes for the buffer: still a change.
            if error.raw_os_error() != Some(ERROR_NOTIFY_ENUM_DIR as i32) {
                eprintln!("disk: the watch of the volume {root} ended: {error}");
                return;
            }
        }
        let Ok(now) = volume(folder) else {
            continue;
        };
        if last.is_none_or(|last| volume_moved(last, now)) {
            last = Some(now);
            changed();
        }
    }
}

/// The size and free space of the volume that holds `folder`.
pub fn volume(folder: &Path) -> Result<HostVolume, String> {
    let path = wide(folder);
    let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: a NUL-terminated path and three out pointers to u64.
    let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut available, &mut total, &mut free) };
    if ok == 0 {
        return Err(format!(
            "reading the free space of the volume that holds {}: {}",
            folder.display(),
            io::Error::last_os_error()
        ));
    }
    // What the service may still write there: below a quota, less than the volume's free space.
    Ok(HostVolume {
        total_bytes: total,
        free_bytes: available.min(free),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn nfr9_the_watch_of_the_volume_begins_and_ends() {
        let folder = std::env::temp_dir();
        assert!(volume(&folder).unwrap().total_bytes > 0);
        let watch = VolumeWatch::start(&folder, Arc::new(|| {})).unwrap();
        // It waits without an end of its own: dropping it has to end it.
        drop(watch);
    }
}
