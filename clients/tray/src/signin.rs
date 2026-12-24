//! Finding the program behind a plan (Claude Code, Codex) and asking whether
//! it is signed in. The program keeps the sign-in; LookPa never reads it.

use crate::account::Plan;
use crate::launch::CREATE_NO_WINDOW;
use crate::logs::{self, SignIn};
use std::ffi::OsStr;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
const STATUS_LIMIT: Duration = Duration::from_secs(20);

/// The first program of `plan` in `path` or in the folders its installers use.
/// A program installed while the tray runs is not on the tray's own PATH, so
/// the brain looks in these folders too (`default_dirs` in windows_trust.py).
fn find_in(plan: Plan, path: Option<&OsStr>, var: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    let on_path = path.map(|p| std::env::split_paths(p).collect::<Vec<_>>());
    let usual = [
        var("APPDATA").map(|d| d.join("npm")),
        var("USERPROFILE").map(|d| d.join(r".local\bin")),
        var("LOCALAPPDATA").map(|d| d.join(r"Microsoft\WinGet\Links")),
    ];
    on_path
        .unwrap_or_default()
        .into_iter()
        .chain(usual.into_iter().flatten())
        .filter(|d| d.is_absolute())
        .flat_map(|d| ["exe", "cmd"].map(|ext| d.join(format!("{}.{ext}", plan.command()))))
        .find(|p| p.is_file())
}

pub fn find(plan: Plan) -> Option<PathBuf> {
    find_in(plan, std::env::var_os("PATH").as_deref(), |name| {
        std::env::var_os(name).map(PathBuf::from)
    })
}

/// `claude auth status` or `codex login status`, hidden, with a time limit. Only its printed status is read.
pub fn state(plan: Plan, program: &Path) -> SignIn {
    // Rust runs a .cmd (npm's launcher) through cmd.exe with safe quoting.
    let Ok(child) = Command::new(program)
        .args(plan.status_args())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    else {
        return SignIn::Unknown;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(STATUS_LIMIT) {
        Ok(Ok(out)) => {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            match plan {
                Plan::Claude => logs::parse_auth_status(&text),
                Plan::ChatGpt => logs::parse_codex_status(&text),
            }
        }
        _ => SignIn::Unknown,
    }
}

/// A visible console running the program's own sign-in, for the user to complete.
pub fn open_console(plan: Plan, program: &Path) -> Result<(), String> {
    Command::new("cmd")
        // cmd drops the outer quotes and keeps the ones around the path.
        .raw_arg(format!("/d /k \"\"{}\" {}\"", program.display(), plan.login_args()))
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not open a console: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lookpa-signin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(dir: &Path, file: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(file);
        std::fs::write(&p, "").unwrap();
        p
    }

    #[test]
    fn a_program_is_found_on_path_or_where_its_installer_puts_it() {
        let root = scratch("find");
        let home = |name: &str| (name == "USERPROFILE").then(|| root.join("home"));
        assert_eq!(find_in(Plan::Claude, None, home), None);
        let native = put(&root.join(r"home\.local\bin"), "claude.exe");
        assert_eq!(
            find_in(Plan::Claude, Some(OsStr::new("")), home),
            Some(native),
            "not on PATH yet"
        );
        let npm = put(&root.join("npm"), "claude.cmd");
        assert_eq!(
            find_in(Plan::Claude, Some(root.join("npm").as_os_str()), home),
            Some(npm),
            "PATH first"
        );
        let path = root.join("npm");
        assert_eq!(
            find_in(Plan::ChatGpt, Some(path.as_os_str()), home),
            None,
            "Claude is not Codex"
        );
        let codex = put(&path, "codex.cmd");
        assert_eq!(find_in(Plan::ChatGpt, Some(path.as_os_str()), home), Some(codex));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_relative_path_entry_is_never_searched() {
        assert_eq!(find_in(Plan::Claude, Some(OsStr::new(".;bin")), |_| None), None);
    }
}
