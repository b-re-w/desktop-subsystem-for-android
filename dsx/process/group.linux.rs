//! A control group for one app: its share of the processors.
//!
//! A program without rights of its own can put a process behind the others and never bring it back
//! (`priority.linux.rs`). The weight of a control group it may write both ways, where the host's
//! service manager gave it the group above. An app whose process runs the guest's kernel too has to
//! come forward again whenever that kernel is interrupted there: it may hold a lock that others wait
//! for. Whoever interrupts it gives the group the usual weight first, and the app's own thread gives
//! it the low one again once it is back in its own code.

use crate::priority::{values, Level};
use std::fs::File;
use std::io::{Error, Result};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

/// The weight of a control group. The app's own process has it too, to go back by itself.
pub struct Weight(File);

impl Weight {
    /// That of the group whose folder is `group`.
    pub fn of(group: &Path) -> Result<Self> {
        // The same as `cpu.weight`, in the host's own steps of nice values.
        File::options()
            .write(true)
            .open(group.join("cpu.weight.nice"))
            .map(Self)
    }

    /// Has the group's processes together run as one process of `level` would.
    pub fn give(&self, level: Level) -> Result<()> {
        let nice = values(level).0.to_string();
        self.0.write_all_at(nice.as_bytes(), 0)
    }
}

/// An app's own control group.
pub struct Group {
    folder: PathBuf,
    weight: Weight,
}

impl Group {
    /// A new one called `name` in the group `above`, which is this program's to divide and has no
    /// process of its own. The app has the usual level there.
    pub fn new(above: &Path, name: &str) -> Result<Self> {
        let has = |says: Error| {
            Error::new(
                says.kind(),
                format!("the host does not let this program divide the processors: {says}"),
            )
        };
        std::fs::write(above.join("cgroup.subtree_control"), "+cpu").map_err(has)?;
        let folder = above.join(name);
        std::fs::create_dir(&folder)?;
        match Weight::of(&folder) {
            Ok(weight) => Ok(Self { folder, weight }),
            Err(error) => {
                let _ = std::fs::remove_dir(&folder);
                Err(error)
            }
        }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Has the process `pid` in the group. What it started before stays where it is.
    pub fn take(&self, pid: u32) -> Result<()> {
        std::fs::write(self.folder.join("cgroup.procs"), pid.to_string())
    }

    pub fn weight(&self) -> &Weight {
        &self.weight
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        // The host refuses it for one that still has a process, which nobody has to know of.
        let _ = std::fs::remove_dir(&self.folder);
    }
}
