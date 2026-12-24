//! The user's adb key while Android runs.
//!
//! The host gives the key at Android's start when the user has one (`dsa-adb.rc`), and again
//! before each connection it lets through to adbd (`AdbKey`), since adb may have made it only
//! then. Only init may write where adbd reads keys, so the daemon leaves the key in a folder of
//! its own ([`FILE`]) and sets [`PROPERTY`]; init copies the key and answers with the same value in
//! [`IN_PLACE_PROPERTY`]. adbd reads its keys anew for each client, so it needs no restart.

use std::sync::Mutex;

use dsa_protocol::control::AdbKeyInPlace;

/// Where the daemon leaves the key for init, on a tmpfs, in a folder only it and init may write.
pub const FILE: &str = "/dev/dsa_adb/key";

/// Where init puts it. Only init writes there; the daemon reads it back.
pub const IN_PLACE: &str = "/data/misc/adb/dsa_adb_keys";

/// Set once [`FILE`] holds a key, to a value no key before had.
pub const PROPERTY: &str = "vendor.dsa.adb_key";

/// Set by init to the value of [`PROPERTY`] whose key it copied to [`IN_PLACE`].
pub const IN_PLACE_PROPERTY: &std::ffi::CStr = c"vendor.dsa.adb_key_in_place";

/// The length of a key: the base64 of a 2048-bit RSA key in Android's own encoding (524 bytes).
const LENGTH: usize = 700;

/// Puts a key in place of the one adbd has, and returns once adbd finds it.
type Put = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Gives adbd the keys the host sends.
pub struct AdbKeys {
    put: Put,
    /// The key this daemon last put in place.
    in_place: Mutex<Option<String>>,
}

impl AdbKeys {
    pub fn new(put: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static) -> AdbKeys {
        AdbKeys {
            put: Box::new(put),
            in_place: Mutex::new(None),
        }
    }

    /// Has adbd accept `key` and no key the host gave before, and says how that went. Keys are
    /// taken one at a time.
    pub fn take(&self, key: &str) -> AdbKeyInPlace {
        AdbKeyInPlace {
            public_key: key.to_string(),
            error: self.put_in_place(key).err().unwrap_or_default(),
        }
    }

    fn put_in_place(&self, key: &str) -> Result<(), String> {
        // One key, and nothing that would make the file hold a second line.
        if key.len() != LENGTH
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        {
            return Err("what the host sent is not an adb public key".into());
        }
        let mut in_place = self.in_place.lock().unwrap_or_else(|e| e.into_inner());
        if in_place.as_deref() == Some(key) {
            return Ok(());
        }
        // Until the new one is there, neither is known to be.
        *in_place = None;
        (self.put)(key)?;
        *in_place = Some(key.to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn key(letter: &str) -> String {
        letter.repeat(LENGTH)
    }

    #[test]
    fn fr36_each_new_key_is_put_in_place_once() {
        let put = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&put);
        let keys = AdbKeys::new(move |key| {
            seen.lock().unwrap().push(key.to_string());
            Ok(())
        });
        for letter in ["a", "a", "b", "a"] {
            let answer = keys.take(&key(letter));
            assert_eq!(
                (answer.public_key, answer.error),
                (key(letter), String::new())
            );
        }
        assert_eq!(*put.lock().unwrap(), vec![key("a"), key("b"), key("a")]);
    }

    #[test]
    fn fr36_a_key_that_did_not_get_there_is_said_and_tried_again() {
        let tries = Arc::new(Mutex::new(0));
        let seen = Arc::clone(&tries);
        let keys = AdbKeys::new(move |_| {
            let mut tries = seen.lock().unwrap();
            *tries += 1;
            if *tries == 1 {
                Err("init said nothing".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(keys.take(&key("a")).error, "init said nothing");
        assert_eq!(keys.take(&key("a")).error, "");
        assert_eq!(*tries.lock().unwrap(), 2);
    }

    #[test]
    fn fr36_what_is_not_one_key_is_never_written() {
        let keys = AdbKeys::new(|_| panic!("it was written"));
        let two_lines = format!("{}\n{}", "a".repeat(LENGTH / 2), "b".repeat(LENGTH / 2 - 1));
        for wrong in ["", "short", two_lines.as_str()] {
            assert!(!keys.take(wrong).error.is_empty(), "{wrong:?}");
        }
    }
}
