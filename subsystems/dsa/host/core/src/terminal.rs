//! The host's terminal for Android: what `dsa shell` adds to the shared core's terminal
//! ([`dsx_process::terminal`], re-exported here): how a shell's messages cross the control
//! channel (never adb), one profile for each Android version, and where Android sees the
//! host's shared folders.
//!
//! The shell itself runs in the guest as the shell user; the guest's control daemon makes its
//! terminal and turns the window size into `TIOCSWINSZ`.

use dsa_protocol::control::{self, envelope::Body};

pub use dsx_process::terminal::*;

/// The product name every profile starts with.
pub const PRODUCT: &str = "DSA";

/// What `dsa shell` takes to open the shell of one Android version.
pub const ANDROID_OPTION: &str = "--android";

/// Where Android sees the host's shared folders: the `Host` folder of its shared storage, by
/// the names a shell meets it under.
pub const SHARED_ROOTS: [&str; 3] = [
    "/sdcard/Host",
    "/storage/emulated/0/Host",
    "/data/media/0/Host",
];

fn encode(body: Body) -> Vec<u8> {
    dsa_protocol::encode(&control::Envelope { body: Some(body) })
}

/// The control frame that opens shell `id` as `spec` says.
pub fn open_frame(id: u64, spec: &ShellSpec) -> Vec<u8> {
    let (rows, cols) = spec.size();
    encode(Body::ShellOpen(control::ShellOpen {
        shell_id: id,
        command: spec.command.clone(),
        rows: rows.into(),
        cols: cols.into(),
        pty: spec.pty,
    }))
}

/// The control frame that carries `message` to shell `id`.
pub fn message_frame(id: u64, message: ShellMessage) -> Vec<u8> {
    encode(match message {
        ShellMessage::Input(data) => Body::ShellInput(control::ShellInput { shell_id: id, data }),
        ShellMessage::Resize { rows, cols } => Body::ShellResize(control::ShellResize {
            shell_id: id,
            rows: rows.into(),
            cols: cols.into(),
        }),
        ShellMessage::EndInput => Body::ShellClose(control::ShellClose {
            shell_id: id,
            hang_up: false,
        }),
        ShellMessage::HangUp => Body::ShellClose(control::ShellClose {
            shell_id: id,
            hang_up: true,
        }),
    })
}

/// Hands what the guest said about a shell to `hub`. Returns false when the body is no
/// shell's.
pub fn from_guest(hub: &ShellHub, body: &Body) -> bool {
    match body {
        Body::ShellOutput(output) => {
            hub.output(output.shell_id, output.data.clone(), output.stderr);
            true
        }
        Body::ShellExited(exited) => {
            hub.exited(
                exited.shell_id,
                exited.exit_code,
                (!exited.error.is_empty()).then(|| exited.error.clone()),
            );
            true
        }
        _ => false,
    }
}

/// One profile for each Android version in `majors` (the newest first), each running
/// `dsa_exe shell --android <major>` and showing `dsa_exe`'s icon. Without known versions,
/// one profile opens the user's Android.
pub fn android_profiles(
    dsa_exe: &str,
    starting_folder: &str,
    majors: &[u32],
) -> Vec<TerminalProfile> {
    let mut majors = majors.to_vec();
    majors.sort_unstable_by(|a, b| b.cmp(a));
    majors.dedup();
    if majors.is_empty() {
        return vec![profile(
            PRODUCT,
            "Android",
            vec![dsa_exe.to_string(), "shell".into()],
            dsa_exe,
            starting_folder,
        )];
    }
    majors
        .into_iter()
        .map(|major| {
            profile(
                PRODUCT,
                &format!("Android {major}"),
                vec![
                    dsa_exe.to_string(),
                    "shell".into(),
                    ANDROID_OPTION.into(),
                    major.to_string(),
                ],
                dsa_exe,
                starting_folder,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr46_one_profile_for_each_android_version_newest_first() {
        let list = android_profiles(r"C:\Program Files\DSA\dsa.exe", "%USERPROFILE%", &[16, 17]);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "DSA (Android 17)");
        assert_eq!(list[1].command[2..], ["--android".to_string(), "16".into()]);
        assert!(list.iter().all(|p| !p.name.starts_with("Android")));
    }

    #[test]
    fn fr46_without_known_versions_one_profile_opens_the_users_android() {
        let list = android_profiles("dsa", "~", &[]);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].command, ["dsa", "shell"]);
    }

    #[test]
    fn fr46_shell_messages_cross_as_control_frames() {
        let body = |frame: Vec<u8>| dsa_protocol::decode(&frame).unwrap().body.unwrap();
        assert!(matches!(
            body(message_frame(3, ShellMessage::HangUp)),
            Body::ShellClose(c) if c.shell_id == 3 && c.hang_up
        ));
        assert!(matches!(
            body(message_frame(3, ShellMessage::Resize { rows: 40, cols: 120 })),
            Body::ShellResize(r) if r.rows == 40 && r.cols == 120
        ));
    }

    #[test]
    fn fr46_the_guests_shell_messages_reach_their_shell() {
        let hub = ShellHub::new();
        let (id, events) = hub.register();
        assert!(from_guest(
            &hub,
            &Body::ShellExited(control::ShellExited {
                shell_id: id,
                exit_code: 1,
                error: String::new(),
            })
        ));
        assert_eq!(
            events.try_recv().unwrap(),
            ShellEvent::Exited {
                code: 1,
                error: None
            }
        );
    }
}
