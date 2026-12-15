//! Runs a command that loses a file: its contents go as they do when the disk it is on is
//! pulled out. For the tests of what a guest is told then.
//!
//!     lose <folder> <command> [argument...]
//!
//! While the command runs, `<folder>/lost` is a folder of files whose contents the host has to
//! ask this program for. It holds the file `page.bin`, which the host has whole at first. Once
//! a file `lose` is made there, the host forgets the contents, this program refuses to give them
//! from then on, and makes the file `gone`. Ends with the command's status.

#[cfg(windows)]
fn main() {
    use std::process::{exit, Command};
    let mut arguments = std::env::args_os().skip(1);
    let (Some(folder), Some(command)) = (arguments.next(), arguments.next()) else {
        eprintln!("usage: lose <folder> <command> [argument...]");
        exit(64);
    };
    let place = lost::Place::new(std::path::Path::new(&folder).join("lost"));
    let mut command = Command::new(command).args(arguments).spawn().unwrap();
    let status = loop {
        if let Some(status) = command.try_wait().unwrap() {
            break status;
        }
        place.lose_when_asked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    drop(place);
    exit(status.code().unwrap_or(1));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("only Windows has a way to lose a file without a disk to pull out");
}

#[cfg(windows)]
mod lost {
    use std::ffi::c_void;
    use std::fs::{create_dir, remove_dir_all, File, OpenOptions};
    use std::io::Write;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};

    use windows_sys::core::{GUID, HRESULT};
    use windows_sys::Win32::Foundation::STATUS_CLOUD_FILE_UNSUCCESSFUL;
    use windows_sys::Win32::Storage::CloudFilters::*;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_NO_BUFFERING;

    const SIZE: usize = 512 << 10;
    /// What the host writes past its cache begins at a multiple of this in memory.
    const SECTOR: usize = 4096;

    pub struct Place {
        path: PathBuf,
        name: Vec<u16>,
        key: CF_CONNECTION_KEY,
    }

    fn check(what: &str, result: HRESULT) {
        assert!(result >= 0, "{what} failed: {result:#x}");
    }

    /// The host asks for contents: there are none.
    unsafe extern "system" fn refuse(
        info: *const CF_CALLBACK_INFO,
        asked: *const CF_CALLBACK_PARAMETERS,
    ) {
        // SAFETY: the host gives both for the time of the call, and a request for contents
        // fills this member of the union.
        let (info, asked) = unsafe { (&*info, (*asked).Anonymous.FetchData) };
        let operation = CF_OPERATION_INFO {
            StructSize: size_of::<CF_OPERATION_INFO>() as u32,
            Type: CF_OPERATION_TYPE_TRANSFER_DATA,
            ConnectionKey: info.ConnectionKey,
            TransferKey: info.TransferKey,
            RequestKey: info.RequestKey,
            ..Default::default()
        };
        let mut answer = CF_OPERATION_PARAMETERS {
            ParamSize: size_of::<CF_OPERATION_PARAMETERS>() as u32,
            Anonymous: CF_OPERATION_PARAMETERS_0 {
                TransferData: CF_OPERATION_PARAMETERS_0_0 {
                    CompletionStatus: STATUS_CLOUD_FILE_UNSUCCESSFUL,
                    Offset: asked.RequiredFileOffset,
                    Length: asked.RequiredLength,
                    ..Default::default()
                },
            },
        };
        // SAFETY: both live across the call and say their sizes.
        unsafe { CfExecute(&operation, &mut answer) };
    }

    impl Place {
        pub fn new(path: PathBuf) -> Place {
            create_dir(&path).unwrap();
            let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            let words = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
            let (who, version) = (words("dsx-test"), words("1"));
            let registration = CF_SYNC_REGISTRATION {
                StructSize: size_of::<CF_SYNC_REGISTRATION>() as u32,
                ProviderName: who.as_ptr(),
                ProviderVersion: version.as_ptr(),
                ProviderId: GUID::from_u128(0x6d1f2a40_0b7e_4c8a_9a55_1f6e2c7d9b31),
                ..Default::default()
            };
            let policies = CF_SYNC_POLICIES {
                StructSize: size_of::<CF_SYNC_POLICIES>() as u32,
                Hydration: CF_HYDRATION_POLICY {
                    Primary: CF_HYDRATION_POLICY_PARTIAL,
                    Modifier: CF_HYDRATION_POLICY_MODIFIER_NONE,
                },
                Population: CF_POPULATION_POLICY {
                    Primary: CF_POPULATION_POLICY_ALWAYS_FULL,
                    Modifier: CF_POPULATION_POLICY_MODIFIER_NONE,
                },
                ..Default::default()
            };
            let flags = CF_REGISTER_FLAG_DISABLE_ON_DEMAND_POPULATION_ON_ROOT;
            // SAFETY: the names and the structures live across the call.
            check("CfRegisterSyncRoot", unsafe {
                CfRegisterSyncRoot(name.as_ptr(), &registration, &policies, flags)
            });
            let calls = [
                CF_CALLBACK_REGISTRATION {
                    Type: CF_CALLBACK_TYPE_FETCH_DATA,
                    Callback: Some(refuse),
                },
                CF_CALLBACK_REGISTRATION {
                    Type: CF_CALLBACK_TYPE_NONE,
                    Callback: None,
                },
            ];
            let mut place = Place {
                path,
                name,
                key: Default::default(),
            };
            // SAFETY: the table ends with its last entry, and `refuse` lives as long as the
            // process.
            check("CfConnectSyncRoot", unsafe {
                CfConnectSyncRoot(
                    place.name.as_ptr(),
                    calls.as_ptr(),
                    null(),
                    CF_CONNECT_FLAG_NONE,
                    &mut place.key,
                )
            });
            let contents = vec![b'd'; SIZE + SECTOR];
            let from = contents.as_ptr().align_offset(SECTOR);
            // Only what is not in the host's cache is read from the disk again.
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(FILE_FLAG_NO_BUFFERING)
                .open(place.path.join("page.bin"))
                .unwrap()
                .write_all(&contents[from..from + SIZE])
                .unwrap();
            place
        }

        pub fn lose_when_asked(&self) {
            let gone = self.path.join("gone");
            if !self.path.join("lose").exists() || gone.exists() {
                return;
            }
            lose(&self.path.join("page.bin"));
            File::create(gone).unwrap();
        }
    }

    fn lose(path: &Path) {
        let file = OpenOptions::new().read(true).write(true).open(path);
        let file = file.unwrap();
        let handle = file.as_raw_handle();
        let identity = 1u8;
        // SAFETY: the handle is the open file's, and the identity is of the size given.
        unsafe {
            check(
                "CfConvertToPlaceholder",
                CfConvertToPlaceholder(
                    handle,
                    (&raw const identity).cast::<c_void>(),
                    1,
                    CF_CONVERT_FLAG_NONE,
                    null_mut(),
                    null_mut(),
                ),
            );
            check(
                "CfSetInSyncState",
                CfSetInSyncState(
                    handle,
                    CF_IN_SYNC_STATE_IN_SYNC,
                    CF_SET_IN_SYNC_FLAG_NONE,
                    null_mut(),
                ),
            );
            check(
                "CfDehydratePlaceholder",
                CfDehydratePlaceholder(handle, 0, -1, CF_DEHYDRATE_FLAG_NONE, null_mut()),
            );
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            // SAFETY: the name lives across the call, and the key is the connection's.
            unsafe {
                CfDisconnectSyncRoot(self.key);
                CfUnregisterSyncRoot(self.name.as_ptr());
            }
            if let Err(why) = remove_dir_all(&self.path) {
                eprintln!("lose: {} is left: {why}", self.path.display());
            }
        }
    }
}
