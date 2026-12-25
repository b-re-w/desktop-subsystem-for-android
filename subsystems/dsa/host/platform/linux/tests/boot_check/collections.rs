//! How long Android's garbage collections took, as ART says it, for a check's log.
//!
//! ART writes a line for each collection it finds worth one, with what it freed and how long it
//! took and paused the app. The times of a collection's phases it adds up only in what it
//! prints on SIGQUIT, which adb's shell user may not send to another user's process. What that
//! user may ask for is a bug report: `dumpstate` runs as root, sends the signal to each Java
//! process that is not cached, and the report has what ART printed ("VM TRACES JUST NOW").

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::host::Booted;
use super::run_bounded;

/// How long [`measure`] may take: a bug report asks every service of Android's.
pub const LIMIT: Duration = Duration::from_secs(1200);
/// How long the bug report itself may take.
const REPORT_LIMIT: Duration = Duration::from_secs(900);
/// The process whose collections hold up every app's window.
const SYSTEM_SERVER: &str = "system_server";

/// One collection, from ART's line about it.
#[derive(Debug, Clone, PartialEq)]
struct Collection {
    /// The process, as Android's log names it (the end of a longer name) and by its ID.
    process: (String, u32),
    /// How long it took, in milliseconds.
    total: f64,
    /// How long it stopped the process, in milliseconds.
    paused: f64,
    /// What it freed of the objects that are not large ones, in KB.
    freed: f64,
}

/// A number followed by one of `units`, times what the unit stands for.
fn amount(text: &str, units: &[(&str, f64)]) -> Option<f64> {
    let at = text.find(|c: char| c.is_ascii_alphabetic());
    let (number, unit) = text.split_at(at.unwrap_or(text.len()));
    let number: f64 = number.parse().ok()?;
    if unit.is_empty() {
        return (number == 0.0).then_some(0.0);
    }
    let scale = units.iter().find(|(name, _)| *name == unit)?.1;
    Some(number * scale)
}

fn milliseconds(text: &str) -> Option<f64> {
    amount(
        text,
        &[("ns", 1e-6), ("us", 1e-3), ("ms", 1.0), ("s", 1000.0)],
    )
}

fn kilobytes(text: &str) -> Option<f64> {
    amount(
        text,
        &[
            ("B", 1.0 / 1024.0),
            ("KB", 1.0),
            ("MB", 1024.0),
            ("GB", 1024.0 * 1024.0),
        ],
    )
}

/// The collection a line of Android's log tells of, if it does.
fn collection(line: &str) -> Option<Collection> {
    let (head, said) = line.split_once(" GC freed ")?;
    // Date, time, process, thread, level, and the process's name up to the first ": ".
    let (head, _) = head.split_once(": ")?;
    let mut words = head.split_whitespace();
    let pid = words.nth(2)?.parse().ok()?;
    let name = words.nth(2)?.to_string();
    let freed = kilobytes(said.split_whitespace().next()?)?;
    let (_, times) = said.split_once(", paused ")?;
    let (paused, total) = times.split_once(" total ")?;
    let mut stopped = 0.0;
    for pause in paused.split(',') {
        stopped += milliseconds(pause)?;
    }
    Some(Collection {
        process: (name, pid),
        total: milliseconds(total.trim())?,
        paused: stopped,
        freed,
    })
}

/// The value in the middle of `values`, or the lower of the two there.
pub fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[(sorted.len() - 1) / 2]
}

/// The collections `lines` tell of, counted by process, as Markdown: the process that spent the
/// most time on them first.
fn table(title: &str, lines: &[String]) -> String {
    let mut processes: BTreeMap<(String, u32), Vec<Collection>> = BTreeMap::new();
    for found in lines.iter().filter_map(|line| collection(line)) {
        processes
            .entry(found.process.clone())
            .or_default()
            .push(found);
    }
    let sum = |of: &[Collection]| of.iter().map(|one| one.total).sum::<f64>();
    let mut processes: Vec<_> = processes.into_iter().collect();
    processes.sort_by(|a, b| sum(&b.1).total_cmp(&sum(&a.1)));
    let mut out = format!(
        "### Garbage collections {title}\n\n| process | collections | all of them s | median ms | maximum ms | paused median ms | paused maximum ms | freed median KB | freed maximum KB |\n|---|---|---|---|---|---|---|---|---|\n"
    );
    for ((name, pid), of) in processes {
        let column = |pick: fn(&Collection) -> f64| {
            let values: Vec<f64> = of.iter().map(pick).collect();
            let most = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            (median(&values), most)
        };
        let (total, paused, freed) = (
            column(|one| one.total),
            column(|one| one.paused),
            column(|one| one.freed),
        );
        out.push_str(&format!(
            "| {name} ({pid}) | {} | {:.1} | {:.0} | {:.0} | {:.1} | {:.1} | {:.0} | {:.0} |\n",
            of.len(),
            sum(&of) / 1000.0,
            total.0,
            total.1,
            paused.0,
            paused.1,
            freed.0,
            freed.1
        ));
    }
    out
}

/// What ART printed of its collections in the traces of a bug report, by process.
fn phase_times<'a>(report: impl Iterator<Item = &'a str>) -> Vec<(String, String)> {
    const FIRST: &str = "Dumping cumulative Gc timings";
    const LAST: &str = "Total native bytes at last GC";
    let mut found: Vec<(String, String)> = Vec::new();
    let (mut pid, mut process, mut inside) = ("", String::new(), false);
    for line in report {
        if let Some(rest) = line.strip_prefix("----- pid ") {
            pid = rest.split(' ').next().unwrap_or_default();
            inside = false;
        } else if let Some(name) = line.strip_prefix("Cmd line: ") {
            process = format!("{} ({pid})", name.trim());
        } else if line.starts_with(FIRST) {
            found.push((process.clone(), String::new()));
            inside = true;
        }
        if inside {
            if let Some((_, said)) = found.last_mut() {
                said.push_str(line);
                said.push('\n');
            }
            inside = !line.starts_with(LAST);
        }
    }
    found
}

/// Has Android make a bug report, and gives what ART printed of its collections in it. Android's
/// copy of the report is removed, so it takes no room in `/data`.
fn ask_art(booted: &Booted, dir: &Path) -> Result<Vec<(String, String)>, String> {
    let zip = dir.join("bugreport.zip");
    let path = zip.to_str().ok_or("the logs' folder has no plain name")?;
    let made = booted.adb.run_for(&["bugreport", path], REPORT_LIMIT);
    booted.adb.shell("rm -f /bugreports/bugreport-*")?;
    made?;
    let text = run_bounded(
        Command::new("unzip").args(["-p", path, "bugreport-*.txt"]),
        Duration::from_secs(60),
        usize::MAX,
    )?;
    let _ = std::fs::remove_file(&zip);
    if !text.status.is_some_and(|status| status.success()) {
        return Err(format!(
            "the bug report could not be read: {}",
            String::from_utf8_lossy(&text.stderr).trim()
        ));
    }
    Ok(phase_times(String::from_utf8_lossy(&text.stdout).lines()))
}

/// Writes how long Android's collections took to the check's log and to its folder: each
/// process's since Android's start, those since the line of its log numbered `from` (which `what`
/// names) if one is given, and the times of the phases. An error when ART gave no phase times of
/// system_server's; the rest is written then as well.
pub fn measure(booted: &Booted, since: Option<(usize, &str)>) -> Result<(), String> {
    booted.log_is_complete()?;
    let mut tables = Vec::new();
    if let Some((from, what)) = since {
        tables.push(table(what, &booted.log.since(from)));
    }
    tables.push(table("since Android's start", &booted.log.since(0)));
    let tables = tables.join("\n");
    println!("{tables}");
    let _ = std::fs::write(booted.dir.join("collections.md"), &tables);

    let processes = ask_art(booted, &booted.dir)?;
    let mut text = String::new();
    for (process, said) in &processes {
        text.push_str(&format!("=== {process} ===\n{said}\n"));
    }
    println!("{text}");
    let _ = std::fs::write(booted.dir.join("collection-phases.txt"), &text);
    if !processes
        .iter()
        .any(|(process, _)| process.starts_with(SYSTEM_SERVER))
    {
        return Err(format!(
            "the bug report has no times of {SYSTEM_SERVER}'s collections, only of {:?}",
            processes.iter().map(|(name, _)| name).collect::<Vec<_>>()
        ));
    }
    Ok(())
}

#[test]
fn fr4_the_collections_are_read_from_androids_log_by_process() {
    let lines: Vec<String> = [
        "2026-12-24 21:01:54.066   457   664 I zygote64: Background concurrent mark compact GC freed 3221KB AllocSpace bytes, 17(648KB) LOS objects, 18% free, 3180KB/3887KB, paused 144us,8.844ms total 263.967ms",
        "2026-12-24 21:04:54.066   692   700 I system_server: Background young concurrent mark compact GC freed 3787KB AllocSpace bytes, 8(184KB) LOS objects, 15% free, 19MB/23MB, paused 989us,55.538ms total 1.852s",
        "2026-12-24 21:04:58.066   692   700 I system_server: NativeAlloc concurrent mark compact GC freed 2MB AllocSpace bytes, 0(0B) LOS objects, 15% free, 19MB/23MB, paused 1ms,9ms total 7s",
        "2026-12-24 21:04:59.066   692   700 I system_server: Waiting for a blocking GC Alloc",
    ]
    .map(str::to_string)
    .to_vec();
    let found = collection(&lines[1]).expect("a collection");
    assert_eq!(found.process, ("system_server".to_string(), 692));
    assert_eq!(found.freed, 3787.0);
    assert!((found.total - 1852.0).abs() < 0.001);
    assert!((found.paused - 56.527).abs() < 0.001);
    assert_eq!(collection(&lines[3]), None);
    let table = table("of a test", &lines);
    let rows: Vec<&str> = table.lines().skip(4).collect();
    assert_eq!(
        rows,
        [
            "| system_server (692) | 2 | 8.9 | 1852 | 7000 | 10.0 | 56.5 | 2048 | 3787 |",
            "| zygote64 (457) | 1 | 0.3 | 264 | 264 | 9.0 | 9.0 | 3221 | 3221 |",
        ]
    );
}

#[test]
fn fr4_the_phase_times_are_read_from_a_bug_report_by_process() {
    let report = "\
------ VM TRACES JUST NOW (/bugreports/dumptrace_abc: 2026-12-24 21:15:00) ------
----- pid 692 at 2026-12-24 21:14:00.000000000+0000 -----
Cmd line: system_server
Dumping cumulative Gc timings
Total GC time: 240.1s
Total native bytes at last GC: 5
\"main\" prio=5 tid=1 Native
----- pid 900 at 2026-12-24 21:14:09.000000000+0000 -----
Process is cached, skipping backtrace due to high chance of timeout.
----- pid 976 at 2026-12-24 21:14:10.000000000+0000 -----
Cmd line: com.android.settings
Dumping cumulative Gc timings
Total GC time: 1.2s
";
    let found = phase_times(report.lines());
    assert_eq!(
        found,
        [
            (
                "system_server (692)".to_string(),
                "Dumping cumulative Gc timings\nTotal GC time: 240.1s\nTotal native bytes at last GC: 5\n".to_string()
            ),
            (
                "com.android.settings (976)".to_string(),
                "Dumping cumulative Gc timings\nTotal GC time: 1.2s\n".to_string()
            ),
        ]
    );
}
