//! The container's own control group: a scope the host's service manager makes for it, so the
//! host counts the memory of the kernel's process and of every guest process together, as one
//! program's, and says how much the computer is short of memory for them.
//!
//! The scope is made with the container's first process in it, before that process runs
//! anything, and every process it starts is born in it. Its memory has no limit and no
//! reservation of the container's own: it is whatever the processes use, which the host takes
//! back as it does any program's. The scope is delegated: the processes run in a group this
//! program makes inside it, whose pressure file the kernel's process may write to ask to be told
//! when memory runs short (a PSI trigger), and the service manager forgets the scope when the
//! last process inside ends.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, Value};

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
/// Where the host's control groups are.
pub(super) const CGROUPS: &str = "/sys/fs/cgroup";
/// The group inside the scope that the container's processes are in.
const LEAF: &str = "guest";

/// A scope's name: unique for this program's process, as the service manager wants.
fn scope_name(launcher: u32, count: u32) -> String {
    format!("dsx-container-{launcher}-{count}.scope")
}

/// The control group folder of the process `pid` by its line in `/proc/<pid>/cgroup` (the
/// unified hierarchy's, `0::<path>`).
pub(super) fn group_folder(lines: &str) -> Option<PathBuf> {
    let path = lines
        .lines()
        .find_map(|line| line.strip_prefix("0::"))?
        .trim();
    if !path.starts_with('/') || path.split('/').any(|part| part == "..") {
        return None;
    }
    Some(PathBuf::from(format!("{CGROUPS}{path}")))
}

/// Puts the process `pid`, which waits to be let go, in a new scope of the service manager of
/// the user this process runs as (the system's for a program started as another user), and
/// returns the scope's control group folder.
pub(super) fn enter(pid: u32, system: bool) -> Result<PathBuf, String> {
    static MADE: AtomicU32 = AtomicU32::new(0);
    let connection = if system {
        Connection::system()
    } else {
        Connection::session()
    }
    .map_err(|e| format!("the service manager cannot be reached: {e}"))?;
    let manager = Proxy::new(&connection, SYSTEMD, SYSTEMD_PATH, MANAGER)
        .map_err(|e| format!("the service manager cannot be reached: {e}"))?;
    // The manager tells of a finished job only to a client that subscribed.
    manager
        .call_method("Subscribe", &())
        .map_err(|e| format!("the service manager refused to tell of its jobs: {e}"))?;
    let mut finished = manager
        .receive_signal("JobRemoved")
        .map_err(|e| format!("the service manager's jobs cannot be followed: {e}"))?;
    let name = scope_name(std::process::id(), MADE.fetch_add(1, Ordering::Relaxed));
    let properties: Vec<(&str, Value<'_>)> = vec![
        ("Description", Value::from("Desktop subsystem container")),
        ("PIDs", Value::from(vec![pid])),
        ("Delegate", Value::from(true)),
        ("CollectMode", Value::from("inactive-or-failed")),
    ];
    let auxiliary: Vec<(&str, Vec<(&str, Value<'_>)>)> = Vec::new();
    let job: OwnedObjectPath = manager
        .call(
            "StartTransientUnit",
            &(name.as_str(), "fail", properties, auxiliary),
        )
        .map_err(|e| format!("the service manager did not make the container's scope: {e}"))?;
    // The scope holds the process once its job is done.
    loop {
        let message = finished
            .next()
            .ok_or("the service manager went away before it made the container's scope")?;
        let Ok((_, path, _, result)) = message
            .body()
            .deserialize::<(u32, OwnedObjectPath, String, String)>()
        else {
            continue;
        };
        if path == job {
            if result != "done" {
                return Err(format!(
                    "the service manager did not make the container's scope: {result}"
                ));
            }
            break;
        }
    }
    let _ = manager.call_method("Unsubscribe", &());
    let lines = std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
        .map_err(|e| format!("the container's control group cannot be read: {e}"))?;
    let scope = group_folder(&lines)
        .ok_or_else(|| "the host has no unified control group hierarchy".to_string())?;
    leaf(&scope, pid)
}

/// The group inside the scope that the container's processes run in. The scope's own files
/// belong to the service manager, but a group this program makes in it is the user's, files and
/// all, so the kernel's process may write its pressure file; and a group's processes have to be
/// in a leaf for the scope to count memory of its own.
fn leaf(scope: &Path, pid: u32) -> Result<PathBuf, String> {
    let leaf = scope.join(LEAF);
    match std::fs::create_dir(&leaf) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("the container's group cannot be made: {e}")),
    }
    std::fs::write(leaf.join("cgroup.procs"), pid.to_string())
        .map_err(|e| format!("the container cannot join its group: {e}"))?;
    // The scope counts the memory of its leaf by itself where the host lets it; where not, the
    // nearest group above that does counts it with others'.
    let _ = std::fs::write(scope.join("cgroup.subtree_control"), "+memory");
    Ok(leaf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_the_containers_scope_is_found_in_the_unified_hierarchy() {
        let lines =
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/dsx-container-7-0.scope\n";
        assert_eq!(
            group_folder(lines).unwrap(),
            PathBuf::from(
                "/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/dsx-container-7-0.scope"
            )
        );
        // A host with only the old hierarchies has no line for the unified one.
        assert!(group_folder("12:memory:/user.slice\n").is_none());
        assert!(group_folder("0::/../etc\n").is_none());
    }

    #[test]
    fn fr49_each_container_has_a_scope_of_its_own() {
        assert_ne!(scope_name(7, 0), scope_name(7, 1));
        assert!(scope_name(7, 0).ends_with(".scope"));
    }
}
