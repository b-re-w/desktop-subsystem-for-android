//! Folders whose access list the user may not change, as those of programs installed for every
//! user: a container starts from one that is open to it, and says so of one that is not.
#![cfg(windows)]

use dsx_process::contain::Container;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Security::{
    CreateRestrictedToken, ImpersonateLoggedOnUser, RevertToSelf, LUA_TOKEN, TOKEN_ALL_ACCESS,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Does `work` with the rights an ordinary user has, also where these tests run as an
/// administrator.
fn ordinary<T>(work: impl FnOnce() -> T) -> T {
    let (mut own, mut token) = (null_mut(), null_mut());
    // SAFETY: this process's own token, and places of this function's. The handles stay open for
    // the rest of the test, and this thread's rights are given back below.
    unsafe {
        let made = OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own) != 0
            && CreateRestrictedToken(own, LUA_TOKEN, 0, null(), 0, null(), 0, null(), &mut token)
                != 0
            && ImpersonateLoggedOnUser(token) != 0;
        assert!(made, "{}", Error::last_os_error());
    }
    let done = work();
    // SAFETY: this thread took the rights above.
    assert_ne!(unsafe { RevertToSelf() }, 0);
    done
}

fn icacls(place: &Path, arguments: &[&str]) -> String {
    let told = std::process::Command::new("icacls")
        .arg(place)
        .args(arguments)
        .output()
        .unwrap();
    assert!(told.status.success(), "{told:?}");
    String::from_utf8_lossy(&told.stdout).into_owned()
}

/// A folder with a program in it whose rights an ordinary user may not change, also as its owner.
/// It is open to every container when `open` says so, and the program only with `program_open`.
fn installed(name: &str, open: bool, program_open: bool) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("dsx-{name}-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let program = folder.join("program");
    // All but changing the rights, which an owner may too unless told otherwise.
    let user = format!("{}:(OI)(CI)(RX,W,D,DC)", std::env::var("USERNAME").unwrap());
    let own = ["/inheritance:r", "/grant"];
    if !program_open {
        std::fs::write(&program, "program").unwrap();
        let user = user.replace("(OI)(CI)", "");
        icacls(&program, &[own[0], own[1], &user]);
    }
    let mut arguments = vec![own[0], own[1], &user, "*S-1-3-4:(OI)(CI)(RX,W,D,DC)"];
    arguments.push("*S-1-5-32-544:(OI)(CI)F");
    if open {
        arguments.push("*S-1-15-2-1:(OI)(CI)RX");
    }
    icacls(&folder, &arguments);
    if program_open {
        std::fs::write(&program, "program").unwrap();
    }
    folder
}

#[test]
fn x_fr11_a_folder_open_to_containers_is_used_by_a_user_who_may_not_change_it() {
    let folder = installed("open", true, true);
    let name = format!("dsx.test.open.{}", std::process::id());
    let container = Container::open(&name).unwrap();
    let before = icacls(&folder, &[]);
    let admitted = ordinary(|| container.admit(&folder));
    let after = icacls(&folder, &[]);
    let dismissed = ordinary(|| container.dismiss(&folder));
    Container::remove(&name).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    admitted.unwrap();
    dismissed.unwrap();
    assert_eq!(after, before, "the folder's list was changed");
}

#[test]
fn x_fr11_a_folder_closed_to_containers_that_the_user_may_not_change_is_named() {
    let closed = installed("closed", false, true);
    // The folder is open and a program in it is not: a start would fail on it later, without a
    // word on why.
    let partly = installed("partly", true, false);
    let program = partly.join("program");
    let name = format!("dsx.test.closed.{}", std::process::id());
    let container = Container::open(&name).unwrap();
    let refused = [&closed, &partly].map(|folder| ordinary(|| container.admit(folder)));
    Container::remove(&name).unwrap();
    std::fs::remove_dir_all(&closed).unwrap();
    std::fs::remove_dir_all(&partly).unwrap();
    for (refused, place) in refused.into_iter().zip([&closed, &program]) {
        let why = refused.unwrap_err();
        assert_eq!(why.kind(), ErrorKind::PermissionDenied);
        let named = format!("{} is closed to them", place.display());
        assert!(why.to_string().contains(&named), "{why}");
    }
}
