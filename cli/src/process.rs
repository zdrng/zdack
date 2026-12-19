//! Running a check with its output captured and a time limit, as Python's
//! `subprocess.run(cmd, cwd=…, capture_output=True, text=True, timeout=…)` does.

use crate::py;
use std::io::Read;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub struct Captured {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// Run `cmd` in `cwd`. `Err` is the reason it could not run or finish, worded as Python's
/// `OSError` and `TimeoutExpired`. On time-out the command is killed; like Python, the run ends
/// only when the command has exited and both of its output streams are closed.
pub fn run_captured(cmd: &[String], cwd: &Path, timeout: Duration) -> Result<Captured, String> {
    let Some((program, args)) = cmd.split_first() else {
        return Err("no command to run".into());
    };
    let mut child = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| py::os_error(&e, program))?;
    let (tx, rx) = mpsc::channel::<(bool, Vec<u8>)>();
    let pipes: [(bool, Option<Box<dyn Read + Send>>); 2] = [
        (true, child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>)),
        (false, child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)),
    ];
    for (is_stdout, pipe) in pipes {
        let tx = tx.clone();
        thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            let _ = tx.send((is_stdout, buf));
        });
    }
    let deadline = Instant::now() + timeout;
    let timed_out = |mut child: std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
        let words: Vec<String> = cmd.iter().map(|w| py::str_repr(w)).collect();
        Err(format!(
            "Command '[{}]' timed out after {} seconds",
            words.join(", "),
            timeout.as_secs()
        ))
    };
    let (mut stdout, mut stderr) = (None, None);
    while stdout.is_none() || stderr.is_none() {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((true, buf)) => stdout = Some(buf),
            Ok((false, buf)) => stderr = Some(buf),
            Err(_) => return timed_out(child),
        }
    }
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => return timed_out(child),
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(py::os_error(&e, program)),
        }
    };
    let text = |buf: Option<Vec<u8>>| py::universal_newlines(&String::from_utf8_lossy(&buf.unwrap_or_default()));
    Ok(Captured {
        status,
        stdout: text(stdout),
        stderr: text(stderr),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(cmd: &[&str]) -> Vec<String> {
        cmd.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn captures_both_streams_and_the_status() {
        let out = run_captured(
            &words(&["sh", "-c", "echo out; echo err >&2; exit 3"]),
            Path::new("/"),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(
            (out.stdout.as_str(), out.stderr.as_str(), out.status.code()),
            ("out\n", "err\n", Some(3))
        );
    }

    #[test]
    fn a_missing_program_reads_as_python_oserror() {
        let err = run_captured(
            &words(&["no-such-zdack-program"]),
            Path::new("/"),
            Duration::from_secs(10),
        )
        .err()
        .unwrap();
        assert_eq!(err, "[Errno 2] No such file or directory: 'no-such-zdack-program'");
    }

    #[test]
    fn a_time_out_kills_the_command() {
        let started = Instant::now();
        let err = run_captured(&words(&["sleep", "30"]), Path::new("/"), Duration::from_secs(1))
            .err()
            .unwrap();
        assert_eq!(err, "Command '['sleep', '30']' timed out after 1 seconds");
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
