//! What sets the kernel's process apart from the guest processes it starts, which run in the same
//! container: a capability of its own, and a token for them that has less than its own.
//!
//! A guest process makes a compartment and connects to the network. What it uses beside that it
//! is handed, open. The guest's disk, its microphone and its cameras, and the pipes to the host's
//! programs are the kernel's process's, so they are open to its capability and not to the
//! container.
//!
//! The token is made by the program that starts the kernel's process: a process in a container
//! makes none with fewer capabilities itself. Windows starts a program with it for the kernel's
//! process without a privilege, since both tokens were made from the same one.

use super::{wide, Capability, Container};
use dsx_base::user::{text_of_sid, OwnedHandle};
use std::ffi::c_void;
use std::io::{Error, Result};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{
    DuplicateHandle, LocalFree, ERROR_SUCCESS, GENERIC_ALL, GENERIC_EXECUTE, HANDLE,
};
use windows_sys::Win32::Security::Authorization::{
    GetSecurityInfo, SetEntriesInAclW, SetSecurityInfo, EXPLICIT_ACCESS_W, GRANT_ACCESS,
    NO_MULTIPLE_TRUSTEE, REVOKE_ACCESS, SET_ACCESS, SE_KERNEL_OBJECT, TRUSTEE_IS_SID,
    TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SetTokenInformation, TokenDefaultDacl, ACL, DACL_SECURITY_INFORMATION,
    NO_INHERITANCE, PSID, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL,
    TOKEN_DUPLICATE, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcessToken, PROCESS_ALL_ACCESS, THREAD_ALL_ACCESS,
};

/// The variable that says to the kernel's process which of its handles is the token for the guest
/// processes. In a guest process, which inherits the variable and not the handle, it means nothing.
const TOKEN: &str = "DSX_GUESTS_TOKEN";

/// How many of [`super::CAPABILITIES`], from the first, a guest process has: those for its
/// compartment and for its connections.
pub(super) const CAPABILITIES: usize = 4;

/// The capability that only the kernel's process of the container `container` has, which is named
/// after the container, so that no other container's has it.
pub(super) fn capability(container: PSID) -> Result<Capability> {
    // SAFETY: the caller's own identifier.
    named(&unsafe { text_of_sid(container) }?)
}

fn named(container: &str) -> Result<Capability> {
    Capability::named(&format!("dsxKernel.{container}"))
}

/// The capability of the kernel's process of the container the host writes as `container`, as the
/// host writes it where it says who may open something.
pub(crate) fn kernel_of(container: &str) -> Result<String> {
    let capability = named(container)?;
    // SAFETY: the identifier just made, which outlives the call.
    unsafe { text_of_sid(capability.0) }
}

/// One entry of an access list, for `who`.
pub(super) fn entry(who: PSID, rights: u32, mode: i32, inheritance: u32) -> EXPLICIT_ACCESS_W {
    EXPLICIT_ACCESS_W {
        grfAccessPermissions: rights,
        grfAccessMode: mode,
        grfInheritance: inheritance,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: who.cast(),
        },
    }
}

/// An access list, freed with `LocalFree`.
struct List(*mut ACL);

impl List {
    /// `list` with `entries` in it.
    ///
    /// # Safety
    ///
    /// `list` is null or a whole list, and the entries' identifiers are open.
    unsafe fn with(list: *const ACL, entries: &[EXPLICIT_ACCESS_W]) -> Result<Self> {
        let mut made = null_mut();
        // SAFETY: the caller's contract, and as many entries as said.
        match unsafe { SetEntriesInAclW(entries.len() as u32, entries.as_ptr(), list, &mut made) } {
            ERROR_SUCCESS => Ok(Self(made)),
            error => Err(Error::from_raw_os_error(error as i32)),
        }
    }
}

impl Drop for List {
    fn drop(&mut self) {
        // SAFETY: the host made the list for this value.
        unsafe { LocalFree(self.0.cast()) };
    }
}

/// Changes who may open what a process with `token` makes and says nothing of.
fn by_default(token: HANDLE, entries: &[EXPLICIT_ACCESS_W]) -> Result<()> {
    let mut length = 0;
    // SAFETY: with no room the call only says how much there has to be.
    unsafe { GetTokenInformation(token, TokenDefaultDacl, null_mut(), 0, &mut length) };
    // Words, so that it is aligned as its pointer needs.
    let mut told = vec![0usize; (length as usize).div_ceil(size_of::<usize>()).max(1)];
    // SAFETY: room of the size given. The list the answer begins with lies in it.
    unsafe {
        if GetTokenInformation(
            token,
            TokenDefaultDacl,
            told.as_mut_ptr().cast(),
            length,
            &mut length,
        ) == 0
        {
            return Err(Error::last_os_error());
        }
        let had = (*told.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl;
        let list = List::with(had, entries)?;
        let now = TOKEN_DEFAULT_DACL {
            DefaultDacl: list.0,
        };
        if SetTokenInformation(
            token,
            TokenDefaultDacl,
            (&raw const now).cast(),
            size_of::<TOKEN_DEFAULT_DACL>() as u32,
        ) == 0
        {
            return Err(Error::last_os_error());
        }
    }
    Ok(())
}

/// Changes who may open the process, thread or token that `object` is a handle of.
fn of_object(object: HANDLE, entries: &[EXPLICIT_ACCESS_W]) -> Result<()> {
    let mut had = null_mut();
    let mut descriptor: *mut c_void = null_mut();
    // SAFETY: an open handle, and places of this function's.
    let read = unsafe {
        GetSecurityInfo(
            object,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut had,
            null_mut(),
            &mut descriptor,
        )
    };
    if read != ERROR_SUCCESS {
        return Err(Error::from_raw_os_error(read as i32));
    }
    // SAFETY: the list read above, which lies in `descriptor`, freed once after its last use.
    let list = unsafe {
        let list = List::with(had, entries);
        LocalFree(descriptor);
        list
    }?;
    // SAFETY: an open handle and a whole list.
    match unsafe {
        SetSecurityInfo(
            object,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            list.0,
            null(),
        )
    } {
        ERROR_SUCCESS => Ok(()),
        error => Err(Error::from_raw_os_error(error as i32)),
    }
}

fn token_of(process: HANDLE, access: u32) -> Result<OwnedHandle> {
    let mut token = null_mut();
    // SAFETY: an open process, and a place of this function's.
    match unsafe { OpenProcessToken(process, access, &mut token) } {
        0 => Err(Error::last_os_error()),
        _ => Ok(OwnedHandle(token)),
    }
}

impl Container {
    /// The token that the kernel's process starts guest processes with, which a new process may
    /// inherit.
    pub(super) fn for_guests(&self) -> Result<OwnedHandle> {
        let token = self.made(CAPABILITIES)?;
        // Another guest process may wait for what one makes and change nothing of it, its threads
        // among it.
        by_default(
            token.0,
            &[entry(
                self.this,
                GENERIC_EXECUTE,
                SET_ACCESS,
                NO_INHERITANCE,
            )],
        )?;
        let mut given = null_mut();
        // SAFETY: an open token of this process, and the copy is owned by what is returned.
        let done = unsafe {
            let this = GetCurrentProcess();
            let access = TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY;
            DuplicateHandle(this, token.0, this, &mut given, access, 1, 0)
        };
        match done {
            0 => Err(Error::last_os_error()),
            _ => Ok(OwnedHandle(given)),
        }
    }

    /// Closes the kernel's process, which runs nothing yet, its first `thread` and what it will
    /// make to the container's other programs. They are open to its own capability instead.
    pub(super) fn close_to_guests(&self, process: HANDLE, thread: HANDLE) -> Result<()> {
        let kernel = self.kernel().0;
        let instead = |rights| {
            [
                entry(self.this, 0, REVOKE_ACCESS, NO_INHERITANCE),
                entry(kernel, rights, GRANT_ACCESS, NO_INHERITANCE),
            ]
        };
        of_object(process, &instead(PROCESS_ALL_ACCESS))?;
        of_object(thread, &instead(THREAD_ALL_ACCESS))?;
        let token = token_of(process, TOKEN_QUERY | TOKEN_ADJUST_DEFAULT)?;
        by_default(token.0, &instead(GENERIC_ALL))
    }
}

/// The variables of a new process, those in `block` or this process's own where it is null, and the
/// one that says that its handle `token` is the token for guest processes.
///
/// # Safety
///
/// `block` is null or variables as Windows gives them: each ends with a zero, and an empty one is
/// the last.
pub(super) unsafe fn told(block: *const u16, token: HANDLE) -> Vec<u16> {
    let value = (token as usize).to_string();
    if block.is_null() {
        return crate::child::with_variable(TOKEN, &value);
    }
    let mut all = Vec::new();
    let mut at = block;
    loop {
        // SAFETY: the caller's contract: `at` is where a variable begins, or the empty one.
        let variable = unsafe {
            let length = (0..).take_while(|&unit| *at.add(unit) != 0).count();
            let variable = std::slice::from_raw_parts(at, length);
            at = at.add(length + 1);
            variable
        };
        if variable.is_empty() {
            break;
        }
        all.push(String::from_utf16_lossy(variable));
    }
    // In the order of their names in capitals, as Windows keeps them.
    let name = |variable: &str| {
        // One that Windows keeps for itself begins with the sign that ends a name.
        let end = variable.char_indices().skip(1).find(|&(_, it)| it == '=');
        variable[..end.map_or(variable.len(), |(at, _)| at)].to_uppercase()
    };
    all.retain(|variable| name(variable) != TOKEN);
    let place = all.partition_point(|variable| name(variable).as_str() < TOKEN);
    all.insert(place, format!("{TOKEN}={value}"));
    let mut made: Vec<u16> = all.iter().flat_map(|it| wide(it.as_ref())).collect();
    made.push(0);
    made
}

/// The token to start guest processes with, when the program that started this one gave it one.
pub(crate) fn token() -> Option<HANDLE> {
    static GIVEN: OnceLock<Option<usize>> = OnceLock::new();
    let given = GIVEN.get_or_init(|| std::env::var(TOKEN).ok()?.parse().ok());
    given.map(|token| token as HANDLE)
}

#[cfg(test)]
mod tests {
    use super::super::open;
    use super::*;
    use std::io::Write;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use windows_sys::Win32::Security::{
        EqualSid, TokenAppContainerSid, TokenCapabilities, GENERIC_MAPPING, PSECURITY_DESCRIPTOR,
        SID_AND_ATTRIBUTES, TOKEN_APPCONTAINER_INFORMATION, TOKEN_GROUPS,
    };
    use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_READ, FILE_GENERIC_WRITE};
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        PROCESS_DUP_HANDLE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };

    /// A container that is gone when the test ends, also when it fails.
    struct Made(String, Container);

    impl Made {
        fn new(name: &str) -> Self {
            let name = format!("dsx.test.{name}.{}", std::process::id());
            let container = Container::open(&name).unwrap();
            Self(name, container)
        }

        /// The tokens of the kernel's process and of a guest process, to ask with.
        fn asking(&self) -> [OwnedHandle; 2] {
            let all = self.1.granted.len();
            [all, CAPABILITIES].map(|count| open::to_ask(&self.1.made(count).unwrap()).unwrap())
        }
    }

    impl Drop for Made {
        fn drop(&mut self) {
            let _ = Container::remove(&self.0);
        }
    }

    #[test]
    fn x_fr2_a_guest_process_has_the_capabilities_it_uses_and_no_other() {
        let made = Made::new("few");
        let token = made.1.for_guests().unwrap();
        let mut told = [0usize; 256];
        let mut length = 0;
        let mut ask = |what| {
            // SAFETY: room of the size given, aligned for what is asked.
            let done = unsafe {
                let room = size_of::<[usize; 256]>() as u32;
                GetTokenInformation(token.0, what, told.as_mut_ptr().cast(), room, &mut length)
            };
            assert_ne!(done, 0, "{}", Error::last_os_error());
            told.as_ptr()
        };
        // SAFETY: each answer is the structure asked for, in room that is kept meanwhile.
        unsafe {
            let inside = (*ask(TokenAppContainerSid).cast::<TOKEN_APPCONTAINER_INFORMATION>())
                .TokenAppContainer;
            assert_ne!(
                EqualSid(inside, made.1.this),
                0,
                "it is in another container"
            );
            let groups = ask(TokenCapabilities).cast::<TOKEN_GROUPS>();
            let has = std::slice::from_raw_parts(
                (&raw const (*groups).Groups).cast::<SID_AND_ATTRIBUTES>(),
                (*groups).GroupCount as usize,
            );
            assert_eq!(has.len(), CAPABILITIES);
            for wanted in &made.1.granted[..CAPABILITIES] {
                assert!(has.iter().any(|one| EqualSid(one.Sid, wanted.0) != 0));
            }
        }
    }

    #[test]
    fn x_fr2_a_folder_let_in_for_the_kernel_is_closed_to_its_guest_processes() {
        let made = Made::new("folder");
        let [kernel, guests] = made.asking();
        let folder = std::env::temp_dir().join(&made.0);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("file"), "file").unwrap();
        let writes = FILE_GENERIC_READ | FILE_GENERIC_WRITE;
        let may = |token, rights| open::may(token, &folder.join("file"), rights).unwrap();
        let mut seen = Vec::new();
        // As a folder was let in before the kernel's process had a capability of its own.
        made.1.admit(&folder, super::super::Right::Read).unwrap();
        for right in [super::super::Right::Write, super::super::Right::ReadAlone] {
            made.1.admit(&folder, right).unwrap();
            seen.push([
                may(&kernel, writes),
                may(&kernel, FILE_GENERIC_READ),
                may(&guests, FILE_GENERIC_READ),
            ]);
            made.1.admit(&folder, super::super::Right::None).unwrap();
        }
        let closed = !may(&kernel, FILE_GENERIC_READ);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(seen, [[true, true, false], [false, true, false]]);
        assert!(closed);
    }

    #[test]
    fn x_fr2_the_kernels_process_is_closed_to_its_guest_processes() {
        let made = Made::new("process");
        let [kernel, guests] = made.asking();
        let reader = Path::new(&std::env::var_os("SystemRoot").unwrap()).join(r"System32\sort.exe");
        let (mut read, mut write) = (null_mut(), null_mut());
        // SAFETY: both ends are made for this test, which owns them.
        let (input, mut kept) = unsafe {
            assert_ne!(CreatePipe(&mut read, &mut write, null(), 0), 0);
            (
                std::fs::File::from_raw_handle(read.cast()),
                std::fs::File::from_raw_handle(write.cast()),
            )
        };
        let nowhere = std::fs::File::options().write(true).open("NUL").unwrap();
        // It reads its input to the end, which is not there yet.
        let started = made
            .1
            .start(&reader, &[], Some((&input, &nowhere)))
            .unwrap();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: an open process, and a place of this test's.
        let read = unsafe {
            GetSecurityInfo(
                started.handle(),
                SE_KERNEL_OBJECT,
                open::ASKED,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(read, ERROR_SUCCESS);
        // Only rights of its own are asked for, so nothing generic is looked up.
        let none = GENERIC_MAPPING::default();
        // SAFETY: the descriptor read above, freed once after its last use.
        unsafe {
            for right in [
                PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_VM_READ,
                PROCESS_DUP_HANDLE,
            ] {
                assert!(open::allows(&kernel, descriptor, right, &none).unwrap());
                assert!(!open::allows(&guests, descriptor, right, &none).unwrap());
            }
            LocalFree(descriptor);
        }
        let _ = kept.write_all(b"a\r\n");
        drop((input, kept));
        assert_eq!(started.wait().unwrap(), 0);
    }

    #[test]
    fn x_fr2_a_user_s_variables_are_kept_beside_the_one_for_the_token() {
        let block = |variables: &[&str]| -> Vec<u16> {
            (variables.iter())
                .flat_map(|it| wide(it.as_ref()))
                .chain([0])
                .collect()
        };
        let users = block(&[
            "=C:=C:\\",
            "Path=C:\\Windows",
            "dsx_guests_token=1",
            "Zed=z",
        ]);
        // SAFETY: a whole block. The handle is only written as a number.
        let made = unsafe { told(users.as_ptr(), 40 as HANDLE) };
        assert_eq!(
            made,
            block(&[
                "=C:=C:\\",
                "DSX_GUESTS_TOKEN=40",
                "Path=C:\\Windows",
                "Zed=z"
            ])
        );
    }

    #[test]
    fn x_fr2_the_kernel_s_capability_is_its_own_containers() {
        let [one, other] = ["capability-one", "capability-other"].map(Made::new);
        let [one, other] = [one, other].map(|made| kernel_of(&made.1.sid().unwrap()).unwrap());
        assert_ne!(one, other);
        assert!(one.starts_with("S-1-15-3-"), "{one}");
    }
}
