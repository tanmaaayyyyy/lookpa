//! Starting and stopping the two hidden children, and the Job Object that
//! guarantees nothing outlives the tray.
//!
//! The children get no console input (stdin is NUL): every question the voice
//! client asks goes to its badge and a physical key, and silence is "no".

use crate::account::{self, Account, Plan};
use crate::cmdline::{self, CmdError};
use crate::logs::{self, BRAIN_READY, CLIENT_READY, SignIn};
use crate::settings::{Listen, Mode, Settings};
use crate::state::{self, Event};
use crate::{keys, setup, shell, signin, speech};
use lookpa_client_core::owner;
use std::fs::File;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BRAIN_START_LIMIT: Duration = Duration::from_secs(120);
const CLIENT_START_LIMIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(150);

#[derive(Clone, Debug)]
pub struct Logs {
    pub dir: PathBuf,
    pub brain: PathBuf,
    pub client: PathBuf,
    pub tray: PathBuf,
}

impl Logs {
    /// `LOOKPA_LOG_DIR`, else `<home>\logs`.
    pub fn new(home: &Path) -> Logs {
        let dir = std::env::var_os("LOOKPA_LOG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("logs"));
        Logs {
            brain: dir.join("brain.log"),
            client: dir.join("client.log"),
            tray: dir.join("tray.log"),
            dir,
        }
    }

    /// One line in tray.log (best effort; the tray never fails because of its log).
    pub fn note(&self, text: &str) {
        use std::io::Write;
        let _ = std::fs::create_dir_all(&self.dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.tray) {
            let _ = writeln!(f, "{text}");
        }
    }
}

/// The two children of one start.
pub struct Running {
    pub brain: Child,
    pub client: Child,
    pub mode: Mode,
}

impl Running {
    /// Some when a child has stopped by itself: on purpose, or not.
    pub fn exited(&mut self, logs: &Logs) -> Option<Event> {
        for (name, is_client, child, log) in [
            ("The brain", false, &mut self.brain, &logs.brain),
            ("The voice client", true, &mut self.client, &logs.client),
        ] {
            if let Ok(Some(status)) = child.try_wait() {
                return Some(state::ended(name, is_client, status.code(), &read(log)));
            }
        }
        None
    }

    /// Kill both with everything they started (the venv Python starts a second
    /// process), client first.
    pub fn stop(&mut self) {
        kill_tree(&mut self.client);
        if self.mode == Mode::Drive {
            crate::shell::release_modifiers();
        }
        kill_tree(&mut self.brain);
    }
}

pub fn kill_tree(child: &mut Child) {
    let _ = Command::new("taskkill")
        .args(["/PID", &child.id().to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

fn read(path: &Path) -> String {
    std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

/// The Python that runs the brain: `LOOKPA_PYTHON`, a `.venv` above the
/// tray's folder (a source checkout), the bundled one beside it, else `python`.
pub fn resolve_python() -> PathBuf {
    if let Some(p) = std::env::var_os("LOOKPA_PYTHON")
        .map(PathBuf::from)
        .filter(|p| p.exists())
    {
        return p;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent()
        .and_then(find_python)
        .unwrap_or_else(|| PathBuf::from("python"))
}

/// The Python that belongs to a tray in `folder`: a source checkout's `.venv`
/// or the installer's `brain\python`, in that folder or one above it.
fn find_python(folder: &Path) -> Option<PathBuf> {
    let mut dir = Some(folder);
    for _ in 0..8 {
        let Some(d) = dir else { break };
        for rel in [r".venv\Scripts\python.exe", r"brain\python\python.exe"] {
            let candidate = d.join(rel);
            if candidate.exists() {
                return Some(candidate);
            }
        }
        dir = d.parent();
    }
    None
}

/// `lookpa-windows.exe`: `LOOKPA_WINDOWS_EXE`, else beside the tray.
pub fn resolve_client() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("LOOKPA_WINDOWS_EXE").map(PathBuf::from) {
        return if p.exists() {
            Ok(p)
        } else {
            Err(format!(
                "LOOKPA_WINDOWS_EXE points at {}, which does not exist.",
                p.display()
            ))
        };
    }
    let beside = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("lookpa-windows.exe")))
        .filter(|p| p.exists());
    beside.ok_or_else(|| "lookpa-windows.exe is not next to the tray app.".to_string())
}

/// What the client is told through its environment: whose brain it talks to,
/// and whether Buddy shows in recordings.
fn client_env<'a>(s: &Settings, token: &'a str, url: &'a str) -> [(&'static str, Option<&'a str>); 3] {
    [
        (owner::TOKEN_ENV, Some(token)),
        (owner::BRAIN_ENV, Some(url)),
        ("LOOKPA_BUDDY_IN_RECORDINGS", s.buddy_in_recordings.then_some("1")),
    ]
}

/// Is `port` free on loopback right now?
pub fn port_is_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// A restart can arrive while the cancelled start is still shutting its brain
/// down, so give the port a few seconds before calling it taken.
fn port_frees_up(port: u16, cancel: &AtomicBool) -> bool {
    let until = Instant::now() + Duration::from_secs(3);
    while !port_is_free(port) {
        if cancel.load(Ordering::SeqCst) || Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// `env` is set on the child; a None value is removed, so that a variable left
/// in the user's own environment cannot turn anything on.
fn spawn_hidden(program: &Path, args: &[String], env: &[(&str, Option<&str>)], log: &Path) -> Result<Child, String> {
    let out = File::create(log).map_err(|e| format!("could not write {}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut command = Command::new(program);
    for (name, value) in env {
        match value {
            Some(v) => command.env(name, v),
            None => command.env_remove(name),
        };
    }
    command
        .args(args)
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONIOENCODING", "utf-8")
        // The client asks in a dialog: it has no console to ask in.
        .env("LOOKPA_CONSENT_DIALOG", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", program.display()))
}

/// Wait until `ready` shows in the log. Fails when the child exits, the time is up or `cancel` is set.
fn wait_ready(
    child: &mut Child,
    name: &str,
    log: &Path,
    ready: &str,
    limit: Duration,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut until = Instant::now() + limit;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let text = read(log);
        if let Ok(Some(_)) = child.try_wait() {
            return Err(logs::explain(name, &text));
        }
        if logs::contains_line(&text, ready) {
            return Ok(());
        }
        // The clock stands still while the user reads the consent dialog.
        if logs::waiting_for_consent(&text) {
            until = Instant::now() + limit;
        }
        if Instant::now() >= until {
            return Err(format!(
                "{name} did not become ready in {} s: {}",
                limit.as_secs(),
                logs::tail(&text, 2)
            ));
        }
        std::thread::sleep(POLL);
    }
}

/// A plan's program must be here and signed in: if not, say so in a dialog
/// that offers the next step. Err is the short reason the start stops.
pub fn need_account(planner: &str) -> Result<(), String> {
    let Account::Plan(plan) = account::of(planner) else {
        return Ok(());
    };
    let Some(program) = signin::find(plan) else {
        offer_install(plan);
        return Err(setup::no_program(plan));
    };
    if signin::state(plan, &program) != SignIn::SignedOut {
        return Ok(());
    }
    if shell::ask(
        &format!("LookPa: sign in to {}", plan.name()),
        &setup::ask_sign_in(plan),
    ) {
        signin::open_console(plan, &program)?;
    }
    Err(setup::signed_out(plan))
}

fn offer_install(plan: Plan) {
    if shell::ask(
        &format!("LookPa: {} is missing", plan.program()),
        &setup::ask_install(plan),
    ) {
        let _ = Command::new("explorer.exe").arg(plan.setup_url()).spawn();
    }
}

/// The menu's "Sign in to ...".
pub fn sign_in(plan: Plan) -> Result<(), String> {
    match signin::find(plan) {
        Some(program) => signin::open_console(plan, &program),
        None => {
            offer_install(plan);
            Ok(())
        }
    }
}

/// Everything a start needs from the menu's side.
pub struct StartPlan {
    pub settings: Settings,
    /// The user accepted the Drive consent text.
    pub drive_consent: bool,
    /// The user accepted the text for the chosen open microphone.
    pub listen_consent: bool,
}

/// Start the brain, wait until it listens, start the client, wait until it is connected.
/// Leaves nothing running on failure.
pub fn start(plan: &StartPlan, logs: &Logs, cancel: &AtomicBool) -> Result<Running, String> {
    let s = &plan.settings;
    let client_args =
        cmdline::client_args(s, plan.drive_consent, plan.listen_consent).map_err(|e: CmdError| e.to_string())?;
    let client_exe = resolve_client()?;
    need_account(&s.planner)?;
    // Live brings its own ears.
    if s.listen != Listen::Live {
        speech::ensure_model(logs, cancel)?;
    }
    if cancel.load(Ordering::SeqCst) {
        return Err("cancelled".into());
    }
    if !port_frees_up(s.port, cancel) {
        return Err(format!(
            "Port {} is already in use (another brain?). Change \"port\" in tray.json, or stop that program.",
            s.port
        ));
    }
    std::fs::create_dir_all(&logs.dir).map_err(|e| format!("could not create {}: {e}", logs.dir.display()))?;

    // The brain allows Drive only to the app that started it: both get a fresh
    // token, which the client proves it holds (clients/core/src/owner.rs).
    let token = owner::random_hex()?;
    let key = match account::of(&s.planner) {
        Account::Key(v) => keys::load(v).map(|k| (v.env(), k)),
        _ => None,
    };
    let brain_env: Vec<_> = [(owner::TOKEN_ENV, Some(token.as_str()))]
        .into_iter()
        .chain(key.as_ref().map(|(name, k)| (*name, Some(k.as_str()))))
        .collect();
    let mut brain = spawn_hidden(&resolve_python(), &cmdline::brain_args(s), &brain_env, &logs.brain)?;
    if let Err(e) = wait_ready(
        &mut brain,
        "The brain",
        &logs.brain,
        BRAIN_READY,
        BRAIN_START_LIMIT,
        cancel,
    ) {
        kill_tree(&mut brain);
        return Err(e);
    }
    let url = cmdline::brain_url(s.port);
    let env = client_env(s, &token, &url);
    let mut client = match spawn_hidden(&client_exe, &client_args, &env, &logs.client) {
        Ok(c) => c,
        Err(e) => {
            kill_tree(&mut brain);
            return Err(e);
        }
    };
    if let Err(e) = wait_ready(
        &mut client,
        "The voice client",
        &logs.client,
        CLIENT_READY,
        CLIENT_START_LIMIT,
        cancel,
    ) {
        kill_tree(&mut client);
        kill_tree(&mut brain);
        return Err(e);
    }
    Ok(Running {
        brain,
        client,
        mode: s.mode,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tray_finds_the_installed_python_and_a_checkouts_venv() {
        let root = std::env::temp_dir().join(format!("lookpa-python-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let put = |rel: &str| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "").unwrap();
            p
        };
        // As installed: LookPa\bin\lookpa-tray.exe and LookPa\brain\python\python.exe.
        let bundled = put(r"LookPa\brain\python\python.exe");
        std::fs::create_dir_all(root.join(r"LookPa\bin")).unwrap();
        assert_eq!(find_python(&root.join(r"LookPa\bin")), Some(bundled));
        let venv = put(r"repo\.venv\Scripts\python.exe");
        assert_eq!(find_python(&root.join(r"repo\clients\target\release")), Some(venv));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_client_gets_the_brains_token_for_that_brain_only() {
        let s = Settings::default();
        let url = cmdline::brain_url(s.port);
        let env = client_env(&s, "token", &url);
        assert!(env.contains(&(owner::TOKEN_ENV, Some("token"))));
        assert!(env.contains(&(owner::BRAIN_ENV, Some(url.as_str()))));
        assert!(env.contains(&("LOOKPA_BUDDY_IN_RECORDINGS", None)));
    }
}
