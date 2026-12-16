//! Runs a command with a program of the host beside it that sends back what it is sent. For the
//! tests of what a guest has to do with such a program.
//!
//!     echo <pipe> <command> [argument...]
//!
//! While the command runs, whoever opens the named pipe `\\.\pipe\<pipe>` hears itself, one at
//! a time. Programs in a container may open it too. Ends with the command's status.

#[cfg(windows)]
fn main() {
    use std::process::{exit, Command};
    let mut arguments = std::env::args_os().skip(1);
    let (Some(pipe), Some(command)) = (arguments.next(), arguments.next()) else {
        eprintln!("usage: echo <pipe> <command> [argument...]");
        exit(64);
    };
    let pipe = echo::Pipe::new(&pipe.to_string_lossy()).expect("the pipe could not be made");
    // It ends with this process.
    std::thread::spawn(move || loop {
        pipe.serve();
    });
    let status = Command::new(command).args(arguments).status().unwrap();
    exit(status.code().unwrap_or(1));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("only a guest on Windows reaches programs of the host so far");
}

#[cfg(windows)]
mod echo {
    use std::fs::File;
    use std::io::{Error, Read, Result, Write};
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{
        GetLastError, LocalFree, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    /// Its owner, and any program in a container.
    const WHO: &str = "D:P(A;;GA;;;OW)(A;;GRGW;;;AC)";

    pub struct Pipe(File);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    impl Pipe {
        pub fn new(name: &str) -> Result<Self> {
            let mut security = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: null_mut(),
                bInheritHandle: 0,
            };
            // SAFETY: both names end with a zero, and what the host allocates is freed once.
            let pipe = unsafe {
                if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide(WHO).as_ptr(),
                    SDDL_REVISION_1,
                    &mut security.lpSecurityDescriptor,
                    null_mut(),
                ) == 0
                {
                    return Err(Error::last_os_error());
                }
                let pipe = CreateNamedPipeW(
                    wide(&format!(r"\\.\pipe\{name}")).as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    65536,
                    65536,
                    0,
                    &security,
                );
                LocalFree(security.lpSecurityDescriptor);
                pipe
            };
            if pipe == INVALID_HANDLE_VALUE {
                return Err(Error::last_os_error());
            }
            // SAFETY: the handle is open and this file's alone.
            Ok(Self(unsafe { File::from_raw_handle(pipe) }))
        }

        /// Answers the next one who opens the pipe, until it closes it.
        pub fn serve(&self) {
            let handle = self.0.as_raw_handle();
            // SAFETY: the file's handle.
            if unsafe { ConnectNamedPipe(handle, null_mut()) } == 0
                // SAFETY: nothing was called since.
                && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED
            {
                panic!("nobody can open the pipe: {}", Error::last_os_error());
            }
            let mut bytes = vec![0; 65536];
            while let Ok(count @ 1..) = (&self.0).read(&mut bytes) {
                if (&self.0).write_all(&bytes[..count]).is_err() {
                    break;
                }
            }
            // SAFETY: as above.
            unsafe { DisconnectNamedPipe(handle) };
        }
    }
}
