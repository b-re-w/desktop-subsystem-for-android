//! Running this program again on Windows, as a child started in the background.

use std::io::Read;
use std::time::Duration;

use super::ChildOutput;
use crate::background_process::{spawn, Background, Output};

/// Runs this program with `args`, waits at most `timeout` for it to end, and returns what
/// it printed. A child that takes longer is ended, and nothing it printed is used, and neither
/// is what one printed that ended with another code than 0: a driver may have ended it. The child
/// starts in the background ([`crate::background_process`]), so the pointer does
/// not turn busy while it runs.
pub fn run_self(args: &[String], timeout: Duration) -> Result<ChildOutput, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let mut child = spawn(&Background {
        args: args.to_vec(),
        output: Output::Capture,
        ..Background::new(exe)
    })
    .map_err(|e| format!("the child process did not start: {e}"))?;
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err("the child process has no output".into());
    };
    // Both pipes are drained while the child runs, so neither fills and stalls it.
    let out = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let err = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    // The wait is on the process handle, which Windows signals when the child ends.
    let code = match child.wait_for(Some(timeout)) {
        Ok(Some(code)) => code,
        _ => {
            let _ = child.kill();
            let _ = child.wait_for(None);
            return Err(format!(
                "the child process did not finish in {} s",
                timeout.as_secs()
            ));
        }
    };
    let stdout = out
        .join()
        .map_err(|_| "the child process's output was lost".to_string())?;
    let stderr = err.join().unwrap_or_default();
    if code != 0 {
        let said = stderr.trim().replace(['\r', '\n'], " ");
        return Err(format!(
            "the child process ended with {code:#x}{}{said}",
            if said.is_empty() { "" } else { ": " }
        ));
    }
    Ok(ChildOutput { stdout, stderr })
}
