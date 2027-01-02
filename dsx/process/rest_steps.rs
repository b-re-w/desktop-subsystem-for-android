//! Leaves out some of what happens as the guest rests, to measure what each step is worth in one run of one build. Not
//! for a release.
//!
//! [`VARIABLE`] in the environment of the kernel's process has the names of the steps that are done, with a comma
//! between two, or `@` and the path of a file with them. The file is read again each time that the guest comes to
//! rest. All are done without the variable, and none with no name.

use std::sync::atomic::{AtomicU32, Ordering};

const VARIABLE: &str = "DSX_REST_STEPS";

/// What may be left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The kernel's process holds none of the kernel's memory.
    Kernel,
    /// The processes give back pieces of it that they did not use.
    Pieces,
    /// The kernel's process holds no page of files that it read.
    Files,
    /// What carries the sound is put away too.
    Sound,
    /// A process gives its compartment up soon after a wake.
    Soon,
    /// With that goes what it touched.
    Touched,
    /// A compartment with processors that nobody uses gives its place to another one.
    Processors,
}

const ALL: [(&str, Step); 7] = [
    ("kernel", Step::Kernel),
    ("pieces", Step::Pieces),
    ("files", Step::Files),
    ("sound", Step::Sound),
    ("soon", Step::Soon),
    ("touched", Step::Touched),
    ("processors", Step::Processors),
];

/// A bit for each that is left out.
static LEFT_OUT: AtomicU32 = AtomicU32::new(0);

pub(crate) fn is_done(step: Step) -> bool {
    LEFT_OUT.load(Ordering::Relaxed) & 1 << step as u32 == 0
}

fn left_out(names: &str) -> u32 {
    let done: Vec<&str> = names.split(',').map(str::trim).collect();
    (ALL.iter().filter(|(name, _)| !done.contains(name)))
        .fold(0, |all, &(_, step)| all | 1 << step as u32)
}

/// The guest comes to rest: which steps are done from now on.
pub(crate) fn look() {
    let Ok(said) = std::env::var(VARIABLE) else {
        return;
    };
    let names = match said.strip_prefix('@') {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(names) => names,
            Err(why) => return eprintln!("rest steps: {path} cannot be read: {why}"),
        },
        None => said,
    };
    LEFT_OUT.store(left_out(&names), Ordering::Relaxed);
    let done: Vec<&str> = (ALL.iter().filter(|(_, step)| is_done(*step)))
        .map(|(name, _)| *name)
        .collect();
    eprintln!("rest steps: [{}]", done.join(","));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_nfr5_a_step_is_done_where_its_name_is_there() {
        assert_eq!(
            left_out("kernel,pieces,files,sound,soon,touched,processors"),
            0
        );
        assert_eq!(left_out(""), 0b111_1111);
        assert_eq!(left_out(" kernel, soon\r\n"), 0b110_1110);
    }
}
