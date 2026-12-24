//! Developer mode's adb authentication: the host gives the guest the user's adb public key, so
//! adb connects without the approval prompt a phone shows.
//!
//! Android's adbd on a user build, booted verified and locked, asks every adb client to sign a
//! token, and accepts a client whose key is in one of its lists of keys. An unknown key needs
//! the user's approval in a dialog the guest cannot show: it has no SystemUI. So at each boot
//! the host reads the key the user's adb signs with (`adbkey.pub` beside `adbkey`, in the
//! user's `.android` folder), and passes it in the boot's bootconfig ([`BOOTCONFIG_KEY`]).
//! init writes it where adbd reads it before anything can start adbd (`dsa-adb.rc`). The service's
//! log says at each start whether Android was given a key, never the key itself.
//!
//! A user may have no key yet when Android starts: adb makes one the first time its server runs,
//! before that server takes any request. So whoever connects to developer mode's port with adb has
//! a key by then, and the host gives the guest the key there is ([`current`]) at each such
//! connection, before it lets the connection through to adbd
//! ([`Session::set_adb_key`](crate::session::Session::set_adb_key)). The connection must wait for
//! it: adb keeps one that adbd did not accept as unauthorized, and does not try it again.
//!
//! The key is public: what adb proves is that it holds the private half, which never leaves the
//! user's folder. Nothing a connection says names a key: the only one given is what the service
//! reads in the user's own folder. Developer mode off still stops adbd.

use std::path::{Path, PathBuf};

/// The bootconfig key the user's adb public key goes under. init reads it as
/// `ro.boot.dsa.adb_key`.
pub const BOOTCONFIG_KEY: &str = "androidboot.dsa.adb_key";

/// The file adb keeps its public key in, in its folder.
pub const PUBLIC_KEY_FILE: &str = "adbkey.pub";

/// The size of an adb public key once its base64 is decoded: a 2048-bit RSA key in Android's
/// own encoding (`ANDROID_PUBKEY_ENCODED_SIZE`).
const ENCODED_SIZE: usize = 524;

/// The adb public key in `text`, the contents of an `adbkey.pub`: its base64, without the
/// `user@host` after it. `None` when it is not one.
pub fn public_key(text: &str) -> Option<String> {
    let key = text.split_whitespace().next()?;
    let base64 = key
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=');
    (base64 && key.len() == ENCODED_SIZE.div_ceil(3) * 4).then(|| key.to_string())
}

/// Where adb keeps its key for a user whose home folder is `home`: `.android` in it, after the
/// folder `ANDROID_USER_HOME` names when the user set one.
pub fn key_files(home: &Path, android_user_home: Option<&Path>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(folder) = android_user_home {
        files.push(folder.join(PUBLIC_KEY_FILE));
    }
    files.push(home.join(".android").join(PUBLIC_KEY_FILE));
    files
}

/// The key in the first of `files` that holds one now.
pub fn current(files: &[PathBuf]) -> Option<String> {
    files
        .iter()
        .find_map(|file| public_key(&std::fs::read_to_string(file).ok()?))
}

/// The bootconfig line that gives the guest the key in the first of `files` that holds one;
/// nothing when none does. Says which in the service's log.
pub fn bootconfig(files: &[PathBuf]) -> String {
    let (line, said) = given(files);
    eprintln!("{said}");
    line
}

/// The bootconfig line of [`bootconfig`], and what the log says of it.
fn given(files: &[PathBuf]) -> (String, String) {
    let mut missed = Vec::new();
    for file in files {
        match std::fs::read_to_string(file) {
            Ok(text) => match public_key(&text) {
                Some(key) => {
                    return (
                        format!("{BOOTCONFIG_KEY} = \"{key}\"\n"),
                        format!(
                            "adb key: this start gives Android the public key in {}",
                            file.display()
                        ),
                    )
                }
                None => missed.push(format!("{} holds no adb public key", file.display())),
            },
            Err(why) => missed.push(format!("{}: {why}", file.display())),
        }
    }
    if missed.is_empty() {
        missed.push("the user's home folder is not known".into());
    }
    let said = format!(
        "adb key: this start gives Android no key; adb makes one the first time it runs, and \
         Android gets it when adb connects ({})",
        missed.join("; ")
    );
    (String::new(), said)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> String {
        "QAAAA".to_string() + &"x".repeat(ENCODED_SIZE.div_ceil(3) * 4 - 5)
    }

    #[test]
    fn fr36_the_users_adb_key_goes_to_the_guest_without_its_user_and_host() {
        let text = format!("{} someone@computer\n", key());
        assert_eq!(public_key(&text), Some(key()));
        assert_eq!(public_key("not a key"), None);
        assert_eq!(public_key(&format!("{}\"", &key()[1..])), None);
        let dir = std::env::temp_dir().join(format!("dsa-adb-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".android")).unwrap();
        std::fs::write(dir.join(".android").join(PUBLIC_KEY_FILE), &text).unwrap();
        let files = key_files(&dir, Some(&dir.join("unset")));
        assert_eq!(
            bootconfig(&files),
            format!("androidboot.dsa.adb_key = \"{}\"\n", key())
        );
        assert_eq!(bootconfig(&[dir.join("none")]), "");
        // adb made the key after the start, and the user removed it since.
        assert_eq!(current(&files), Some(key()));
        std::fs::remove_file(&files[1]).unwrap();
        assert_eq!(current(&files), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr36_the_log_says_whether_a_start_gave_android_a_key_and_never_the_key() {
        let dir = std::env::temp_dir().join(format!("dsa-adb-keys-said-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (none, cut, whole) = (dir.join("none"), dir.join("cut"), dir.join("whole"));
        std::fs::write(&cut, &key()[..100]).unwrap();
        std::fs::write(&whole, key()).unwrap();

        let (line, said) = given(&[none.clone(), cut.clone()]);
        assert_eq!(line, "");
        assert!(said.contains("gives Android no key"), "{said}");
        assert!(said.contains(&none.display().to_string()), "{said}");
        assert!(
            said.contains(&format!("{} holds no adb public key", cut.display())),
            "{said}"
        );
        assert!(given(&[]).1.contains("home folder is not known"));

        let (line, said) = given(&[none, whole.clone()]);
        assert!(line.contains(&key()));
        assert!(said.contains(&whole.display().to_string()), "{said}");
        assert!(!said.contains(&key()[..20]), "{said}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
