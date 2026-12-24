//! The first-run download of the speech model, through the brain's own
//! `lookpa speech-model` command, which checks every file against its hash.

use crate::cmdline;
use crate::launch::{CREATE_NO_WINDOW, Logs, kill_tree, resolve_python};
use crate::progress::Progress;
use crate::setup::{self, InstallLine, ModelState, SPEECH_MODEL};
use crate::shell;
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(200);

/// How a download ended.
#[derive(Debug, PartialEq, Eq)]
enum End {
    Done,
    Cancelled,
    Failed(String),
}

fn command(action: &str, model: Option<&str>) -> Command {
    let mut c = Command::new(resolve_python());
    c.args(cmdline::PYTHON_FLAGS)
        .args(["-m", "lookpa.cli", "speech-model", action])
        .args(model)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    c
}

fn state() -> ModelState {
    match command("status", None).output() {
        Ok(out) => setup::parse_model_status(&String::from_utf8_lossy(&out.stdout)),
        Err(_) => ModelState::Unknown,
    }
}

/// Run `install` and follow its lines. `show` gets each new percentage;
/// `stop` is asked several times a second.
fn follow(mut install: Command, show: impl Fn(u32), stop: impl Fn() -> bool) -> End {
    let mut child = match install.stdout(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => return End::Failed(format!("Could not start the download: {e}")),
    };
    let (tx, rx) = channel();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    let end = loop {
        if stop() {
            break End::Cancelled;
        }
        match rx.recv_timeout(POLL).map(|l| setup::parse_install_line(&l)) {
            Ok(InstallLine::Percent(p)) => show(p),
            Ok(InstallLine::Ready) => break End::Done,
            Ok(InstallLine::Failed(why)) => break End::Failed(why),
            Ok(InstallLine::Other) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                break End::Failed("The download stopped before it was done.".into());
            }
        }
    };
    if end == End::Cancelled {
        kill_tree(&mut child);
    } else {
        let _ = child.wait();
    }
    end
}

/// Make sure the speech model is here: ask, download with a progress window,
/// and explain a failure. Err is the short reason the start stops.
pub fn ensure_model(logs: &Logs, cancel: &AtomicBool) -> Result<(), String> {
    if state() != ModelState::Missing {
        return Ok(());
    }
    let stopped = || cancel.load(Ordering::SeqCst);
    if stopped() || !shell::ask("LookPa: speech model", &setup::ask_download()) || stopped() {
        return Err(setup::NO_MODEL.into());
    }
    logs.note("speech model: download started");
    let window = Progress::open(
        "LookPa: downloading the speech model",
        &format!("Downloading {} from huggingface.co", setup::SPEECH_MODEL_SIZE),
    );
    let end = follow(
        command("install", Some(SPEECH_MODEL)),
        |p| window.set(p),
        || stopped() || window.cancelled(),
    );
    drop(window);
    logs.note(&format!("speech model: {end:?}"));
    match end {
        End::Done => Ok(()),
        End::Cancelled => {
            // Ending the download leaves its unfinished file: take it away.
            let _ = command("remove", Some(SPEECH_MODEL)).output();
            Err(setup::NO_MODEL.into())
        }
        End::Failed(why) => {
            shell::tell("LookPa: speech model", &setup::download_failed(&why));
            Err(setup::NO_MODEL.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn cmd(script: &str) -> Command {
        let mut c = Command::new("cmd");
        c.raw_arg(format!("/d /c {script}")).stdin(Stdio::null());
        c
    }

    #[test]
    fn a_download_reports_progress_until_it_is_ready() {
        let seen = RefCell::new(vec![]);
        let end = follow(
            cmd("echo progress 0.10& echo progress 1.00& echo ready"),
            |p| seen.borrow_mut().push(p),
            || false,
        );
        assert_eq!(end, End::Done);
        assert_eq!(*seen.borrow(), [10, 100]);
    }

    #[test]
    fn no_internet_and_a_dead_helper_are_failures_with_a_reason() {
        let end = follow(
            cmd("echo error Download failed. Check your connection.& exit 1"),
            |_| {},
            || false,
        );
        assert_eq!(end, End::Failed("Download failed. Check your connection.".into()));
        assert!(matches!(follow(cmd("exit 3"), |_| {}, || false), End::Failed(why) if why.contains("stopped")));
    }

    #[test]
    fn cancel_ends_the_helper_at_once() {
        let began = std::time::Instant::now();
        assert_eq!(follow(cmd("ping -n 30 127.0.0.1"), |_| {}, || true), End::Cancelled);
        assert!(began.elapsed() < Duration::from_secs(15));
    }
}
