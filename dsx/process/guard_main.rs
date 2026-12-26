//! `dsx-process-guard <control group>`: keeps the container in that control group from the
//! host's own services, for a user's program that may not attach what does so itself
//! (`contain/guard.linux.rs`).
//!
//! It is the one program of a container's that is given privileges, by its installation:
//! `cap_net_admin,cap_bpf=ep`. It takes only a control group of the user who runs it, says an
//! empty line once the guard is attached, or why it is not, and then has the guard follow the
//! host's own addresses until its input ends.

#[cfg(target_os = "linux")]
#[path = "contain/guard.linux.rs"]
mod guard;
#[cfg(target_os = "linux")]
#[path = "guard_main.linux.rs"]
mod host;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    host::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("dsx-process-guard is for Linux, whose containers it guards");
    std::process::ExitCode::FAILURE
}
