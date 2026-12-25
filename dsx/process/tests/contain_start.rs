//! What a program is started with in a container, beyond its arguments: the host's own terminal
//! program says what it was given.
#![cfg(windows)]

use dsx_process::contain::{Container, Start};
use std::cell::Cell;
use std::fs::File;
use std::io::Error;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use windows_sys::Win32::System::JobObjects::{CreateJobObjectW, IsProcessInJob};

/// A container of one test, and a folder outside it for what its programs write.
struct Test {
    name: String,
    folder: PathBuf,
}

impl Test {
    fn new(name: &str) -> Self {
        let name = format!("dsx.test.{name}.{}", std::process::id());
        let folder = std::env::temp_dir().join(&name);
        std::fs::create_dir_all(&folder).unwrap();
        Self { name, folder }
    }

    /// Runs the terminal program with no leave at all and gives what it wrote.
    fn ask(&self, how: Start) -> std::io::Result<String> {
        let container = Container::open_with(&self.name, &[])?;
        let written = self.folder.join("written");
        let (input, output) = (File::open("NUL")?, File::create(&written)?);
        let how = Start {
            streams: Some((&input, &output)),
            ..how
        };
        container.start_with(&terminal(), &how)?.wait()?;
        Ok(String::from_utf8_lossy(&std::fs::read(&written)?).into_owned())
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
        let _ = Container::remove(&self.name);
    }
}

fn system() -> PathBuf {
    Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32")
}

fn terminal() -> PathBuf {
    system().join("cmd.exe")
}

fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.trim_end().to_owned())
        .collect()
}

#[test]
fn x_nfr3_a_program_inside_gets_the_variables_and_the_folder_it_is_given() {
    let test = Test::new("start-variables");
    let own = std::env::var_os("SystemRoot").unwrap();
    let variables = [("SystemRoot".into(), own), ("GIVEN".into(), "to it".into())];
    let how = Start {
        line: Some("cmd /d /c set & cd"),
        environment: Some(&variables),
        folder: Some(&system()),
        ..Start::default()
    };
    let told = lines(&test.ask(how).unwrap());
    assert!(told.contains(&"GIVEN=to it".to_owned()), "{told:?}");
    // This program has it, and says nothing of it to the one inside.
    assert!(std::env::var_os("USERPROFILE").is_some());
    assert!(!told.iter().any(|line| line.starts_with("USERPROFILE=")));
    // Nor where the user's own folder is: Windows needs the name, and gives the container's.
    let own = format!("LOCALAPPDATA={}", std::env::var("LOCALAPPDATA").unwrap());
    assert!(!told.contains(&own), "{told:?}");
    let folder = told.last().map(PathBuf::from);
    assert_eq!(folder, Some(system()), "{told:?}");
}

#[test]
fn x_nfr3_a_program_inside_has_this_ones_variables_when_none_are_given() {
    let test = Test::new("start-as-ever");
    let how = Start {
        line: Some("cmd /d /c set"),
        ..Start::default()
    };
    let told = lines(&test.ask(how).unwrap());
    let own = format!("USERPROFILE={}", std::env::var("USERPROFILE").unwrap());
    assert!(told.contains(&own), "{told:?}");
}

#[test]
fn x_nfr3_a_program_inside_is_in_the_jobs_it_is_given_before_it_runs() {
    let test = Test::new("start-jobs");
    let jobs = [(); 2].map(|()| {
        // SAFETY: a job with no attributes and no name, whose handle is this test's own.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            assert!(!job.is_null(), "{}", Error::last_os_error());
            OwnedHandle::from_raw_handle(job.cast())
        }
    });
    let within = Cell::new([0; 2]);
    let before = |process: BorrowedHandle, _: BorrowedHandle| {
        within.set(jobs.each_ref().map(|job| {
            let mut held = 0;
            // SAFETY: both handles are open.
            let asked = unsafe {
                IsProcessInJob(
                    process.as_raw_handle().cast(),
                    job.as_raw_handle().cast(),
                    &mut held,
                )
            };
            assert_ne!(asked, 0, "{}", Error::last_os_error());
            held
        }));
        Ok(())
    };
    let how = Start {
        line: Some("cmd /d /c echo ran"),
        jobs: &jobs.each_ref().map(|job| job.as_handle()),
        before: Some(&before),
        ..Start::default()
    };
    let told = test.ask(how).unwrap();
    assert_eq!(within.get(), [1, 1]);
    assert!(told.contains("ran"), "{told:?}");
}

#[test]
fn x_nfr3_a_program_that_cannot_be_made_ready_never_runs() {
    let test = Test::new("start-refused");
    let refuse = |_: BorrowedHandle, _: BorrowedHandle| Err(Error::other("not ready"));
    let how = Start {
        line: Some("cmd /d /c echo ran"),
        before: Some(&refuse),
        ..Start::default()
    };
    let refused = test.ask(how).unwrap_err();
    assert_eq!(refused.to_string(), "not ready");
    let written = std::fs::read(test.folder.join("written")).unwrap();
    assert!(written.is_empty());
}
