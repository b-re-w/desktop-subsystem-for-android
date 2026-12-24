//! What the kernel says of the guest's memory reaches who asked for it, and nobody else.

use dsx_kernel::census::{Census, Figures, Process};
use std::time::Duration;

const SOON: Duration = Duration::from_secs(10);

fn process(pid: u32, name: &str) -> Process {
    Process {
        space: u64::from(pid),
        pid,
        user: 1000,
        adjustment: 0,
        name: name.into(),
    }
}

#[test]
fn nfr1_a_process_that_runs_another_program_is_told_by_its_new_name() {
    let census = Census::new();
    let tell = |name: &str| {
        census.begin();
        census.process(process(7, name));
        census.end(&[]);
        true
    };
    let first = census.ask(SOON, || tell("zygote64")).unwrap();
    assert_eq!(first.processes, [process(7, "zygote64")]);
    // Nothing of the first answer is kept.
    let then = census.ask(SOON, || tell("com.example.notes")).unwrap();
    assert_eq!(then.processes, [process(7, "com.example.notes")]);
}

#[test]
fn nfr1_the_kernels_figures_are_taken_in_their_order() {
    let census = Census::new();
    let words: Vec<u64> = (1..=11).collect();
    let told = census.ask(SOON, || {
        census.begin();
        census.end(&words);
        true
    });
    let figures = told.unwrap().figures.unwrap();
    assert_eq!(
        [figures.shared_memory, figures.files, figures.names],
        [1, 2, 3]
    );
    assert_eq!(
        [figures.records, figures.page_tables, figures.stacks],
        [4, 5, 6]
    );
    assert_eq!(
        [figures.per_processor, figures.lent, figures.free],
        [7, 8, 9]
    );
    assert_eq!([figures.files_in_place, figures.given_back], [10, 11]);
}

#[test]
fn nfr1_free_pages_the_host_has_back_are_not_counted_as_the_kernels() {
    let figures = Figures {
        free: 5 << 10,
        given_back: 44 << 10,
        ..Figures::default()
    };
    assert_eq!(figures.in_use(283 << 10), 239 << 10);
    // The two are counted one after the other, and a piece may go in between.
    assert_eq!(figures.in_use(40 << 10), 0);
}

#[test]
fn nfr1_the_end_of_an_earlier_answer_is_not_taken_for_this_one() {
    let census = Census::new();
    // The kernel is asked, and goes on with what it said to someone who left.
    let none = census.ask(Duration::from_millis(20), || {
        census.process(process(1, "init"));
        census.end(&[]);
        true
    });
    assert_eq!(none, None);
    // What comes with nobody waiting is let go.
    census.begin();
    census.end(&[]);
    assert_eq!(census.ask(SOON, || false), None);
}
