//! The user's shared folders on a host that asks the user before a program of theirs opens one
//! (macOS's privacy consent), as the host's service sees them.
//!
//! The consent is one program's, and only a program in the user's own session can ask for it. So
//! that program (the holder) opens the folders for the guest's kernel, and tells the service what
//! became of each ([`FolderState`]); the guest is shown the folders the holder has, and no other.
//! A folder the user refused, or has not answered for yet, keeps neither the guest nor the other
//! folders waiting: it comes once the holder has it.
//!
//! Nothing here asks again on a timer. The holder is told each time the settings are saved, which
//! is when it looks at a refused folder again, and it tells of each change itself.

use std::sync::{Mutex, MutexGuard, PoisonError};

use dsx_protocol::host_api::types;
use dsx_protocol::queue::Bell;

/// What became of one of the user's shared folders. Every host's settings show it by these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FolderState {
    /// The guest shows it.
    Shared,
    /// The host asks the user, or the program that opens the folders does not run.
    Waiting,
    /// The user, or their organization, does not let the subsystem into it.
    Refused,
}

impl FolderState {
    pub const ALL: [FolderState; 3] = [
        FolderState::Shared,
        FolderState::Waiting,
        FolderState::Refused,
    ];

    /// The state's name on the wire: "shared", "waiting" or "refused".
    pub fn as_str(self) -> &'static str {
        match self {
            FolderState::Shared => "shared",
            FolderState::Waiting => "waiting",
            FolderState::Refused => "refused",
        }
    }

    /// The state a name on the wire stands for, if this build knows it.
    pub fn from_wire(name: &str) -> Option<FolderState> {
        Self::ALL.into_iter().find(|state| state.as_str() == name)
    }
}

/// Folders by name, each with its state, in the order the settings list them.
pub type FolderStates = Vec<(String, FolderState)>;

/// `states` as local API messages.
pub fn states_to_wire(states: &[(String, FolderState)]) -> Vec<types::SharedFolderState> {
    let state = |(folder, state): &(String, FolderState)| types::SharedFolderState {
        folder: folder.clone(),
        state: state.as_str().to_owned(),
    };
    states.iter().map(state).collect()
}

/// The states in local API messages. One this build does not know is left out.
pub fn states_from_wire(states: Vec<types::SharedFolderState>) -> FolderStates {
    let state =
        |one: types::SharedFolderState| Some((one.folder, FolderState::from_wire(&one.state)?));
    states.into_iter().filter_map(state).collect()
}

/// The user's shared folders that a program of theirs holds for their guest.
pub struct HeldFolders {
    now: Mutex<Now>,
    is_kernel: Box<dyn Fn(u32) -> bool + Send + Sync>,
}

#[derive(Default)]
struct Now {
    /// The folders the settings share, and how many times they were saved.
    wanted: Vec<String>,
    saves: u64,
    holder: Option<Holder>,
    next: u64,
    /// What the holder said of the folders, and whether since they were last saved.
    told: FolderStates,
    answered: bool,
}

struct Holder {
    id: u64,
    bell: Bell,
}

impl HeldFolders {
    /// `is_kernel` says whether the process with a number is the one the guest's kernel runs in,
    /// and waits for a start under way to know.
    pub fn new(is_kernel: impl Fn(u32) -> bool + Send + Sync + 'static) -> HeldFolders {
        HeldFolders {
            now: Mutex::default(),
            is_kernel: Box::new(is_kernel),
        }
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The settings were saved, with `folders` shared.
    pub fn want(&self, folders: Vec<String>) {
        let mut now = self.now();
        // One that is taken away and given again is shown again only once the holder has it again.
        now.told.retain(|(name, _)| folders.contains(name));
        now.wanted = folders;
        now.saves += 1;
        now.answered = false;
        if let Some(holder) = &now.holder {
            holder.bell.ring();
        }
    }

    /// A program of the user's holds the folders from now on, in place of any other. `bell` is
    /// rung each time [`Self::wanted`] has something new for it. What is given back is its number.
    pub fn hold(&self, bell: &Bell) -> u64 {
        let mut now = self.now();
        now.next += 1;
        let holder = Holder {
            id: now.next,
            bell: bell.clone(),
        };
        now.told.clear();
        now.answered = false;
        if let Some(before) = now.holder.replace(holder) {
            before.bell.ring();
        }
        now.next
    }

    /// The folders `holder` is to hold, with the number of the save they come from; `None` once
    /// another holds them.
    pub fn wanted(&self, holder: u64) -> Option<(u64, Vec<String>)> {
        let now = self.now();
        let held = now.holder.as_ref().is_some_and(|now| now.id == holder);
        held.then(|| (now.saves, now.wanted.clone()))
    }

    /// `holder` says what became of the folders. False when that changes nothing.
    pub fn told(&self, holder: u64, mut states: FolderStates) -> bool {
        let mut now = self.now();
        if now.holder.as_ref().is_none_or(|now| now.id != holder) {
            return false;
        }
        states.retain(|(name, _)| now.wanted.contains(name));
        let changed = !now.answered || now.told != states;
        now.told = states;
        now.answered = true;
        changed
    }

    /// `holder` is gone, and the folders with it. False when another had taken its place.
    pub fn gone(&self, holder: u64) -> bool {
        let mut now = self.now();
        if now.holder.as_ref().is_none_or(|now| now.id != holder) {
            return false;
        }
        now.holder = None;
        now.told.clear();
        now.answered = false;
        true
    }

    /// The folders the guest can be shown now.
    pub fn shared(&self) -> Vec<String> {
        let now = self.now();
        let told = now.told.iter();
        told.filter(|(_, state)| *state == FolderState::Shared)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// What became of each folder the settings share. One the holder left out in its answer is a
    /// folder the user does not have.
    pub fn states(&self) -> FolderStates {
        let now = self.now();
        let state = |name: &String| {
            let told = now.told.iter().find(|(told, _)| told == name);
            let state = told.map(|(_, state)| *state);
            let state = state.or((!now.answered).then_some(FolderState::Waiting))?;
            Some((name.clone(), state))
        };
        now.wanted.iter().filter_map(state).collect()
    }

    /// Whether the process `process` is the one the guest's kernel runs in.
    pub fn is_kernel(&self, process: u32) -> bool {
        (self.is_kernel)(process)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FolderState::{Refused, Shared, Waiting};

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn states(states: &[(&str, FolderState)]) -> FolderStates {
        let state = |(name, state): &(&str, FolderState)| (name.to_string(), *state);
        states.iter().map(state).collect()
    }

    #[test]
    fn fr29_each_state_of_a_shared_folder_crosses_the_wire_unchanged() {
        let all = states(&[("a", Shared), ("b", Waiting), ("c", Refused)]);
        let mut wire = states_to_wire(&all);
        wire.push(types::SharedFolderState {
            folder: "d".into(),
            state: "something-new".into(),
        });
        assert_eq!(states_from_wire(wire), all);
    }

    #[test]
    fn fr29_the_guest_is_shown_only_the_folders_the_holder_has() {
        let folders = HeldFolders::new(|process| process == 7);
        folders.want(names(&["Documents", "Music", "Videos"]));
        let nobody = states(&[
            ("Documents", Waiting),
            ("Music", Waiting),
            ("Videos", Waiting),
        ]);
        assert_eq!(folders.states(), nobody);
        assert!(folders.shared().is_empty());

        let bell = Bell::new();
        let holder = folders.hold(&bell);
        let (save, wanted) = folders.wanted(holder).unwrap();
        assert_eq!(wanted, names(&["Documents", "Music", "Videos"]));
        // The user has no folder for videos, and one nobody asked for is not taken.
        let said = [
            ("Documents", Shared),
            ("Music", Refused),
            ("Desktop", Shared),
        ];
        assert!(folders.told(holder, states(&said)));
        assert!(!folders.told(holder, states(&said)));
        assert_eq!(folders.shared(), names(&["Documents"]));
        assert_eq!(
            folders.states(),
            states(&[("Documents", Shared), ("Music", Refused)])
        );

        // Each save is told, also one that changes nothing: a refused folder is looked at again.
        let mut seen = 0;
        folders.want(names(&["Documents", "Music", "Videos"]));
        assert!(bell.wait(&mut seen));
        assert!(folders.wanted(holder).unwrap().0 > save);
        assert_eq!(folders.shared(), names(&["Documents"]));

        // Taken away and given again, it is shown once the holder has it again.
        folders.want(names(&["Music"]));
        folders.want(names(&["Documents", "Music"]));
        assert!(folders.shared().is_empty());

        assert!(folders.is_kernel(7) && !folders.is_kernel(8));
    }

    #[test]
    fn fr29_the_folders_go_with_the_program_that_holds_them() {
        let folders = HeldFolders::new(|_| false);
        folders.want(names(&["Music"]));
        let (first, second) = (Bell::new(), Bell::new());
        let before = folders.hold(&first);
        folders.told(before, states(&[("Music", Shared)]));
        let now = folders.hold(&second);
        let mut seen = 0;
        assert!(first.wait(&mut seen));
        assert_eq!(folders.wanted(before), None);
        assert!(folders.shared().is_empty());
        assert!(!folders.told(before, states(&[("Music", Shared)])));
        assert!(!folders.gone(before));
        assert!(folders.told(now, states(&[("Music", Shared)])));
        assert!(folders.gone(now));
        assert!(folders.shared().is_empty());
        assert_eq!(folders.states(), states(&[("Music", Waiting)]));
    }
}
