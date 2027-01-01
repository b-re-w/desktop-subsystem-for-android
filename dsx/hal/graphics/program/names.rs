//! What a subsystem calls its renderer.

use std::sync::OnceLock;

/// The names in the log lines and of the threads.
#[derive(Debug)]
pub struct Names {
    /// The renderer's program, without the platform's extension.
    pub program: &'static str,
}

impl Names {
    /// The name of the thread that does `what`.
    pub fn thread(&self, what: &str) -> String {
        format!("{}-{what}", self.program)
    }
}

static NAMES: OnceLock<&'static Names> = OnceLock::new();

/// Names the renderer in this process. A program calls it first thing; the first call wins.
pub fn use_names(names: &'static Names) {
    let _ = NAMES.set(names);
}

/// This process's names for the renderer.
pub fn names() -> &'static Names {
    static PLAIN: Names = Names { program: "dsx-gfx" };
    NAMES.get().copied().unwrap_or(&PLAIN)
}

static GPU_LIST: OnceLock<&'static str> = OnceLock::new();

/// Names the subsystem's command that lists the GPUs, for what the user is told to do. The first call wins.
pub fn use_gpu_list(command: &'static str) {
    let _ = GPU_LIST.set(command);
}

/// That command, where the subsystem has one.
pub fn gpu_list() -> Option<&'static str> {
    GPU_LIST.get().copied()
}
