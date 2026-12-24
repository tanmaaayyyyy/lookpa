//! What a new user may still need before the first start: the speech model
//! (downloaded once, only after a yes) and an AI account. The texts and the
//! reading of what the helpers print are here, so they test without a window.

use crate::account::Plan;
use crate::settings::Listen;

/// The speech model the tray's brain uses (`cmdline::brain_args`).
pub const SPEECH_MODEL: &str = "parakeet:v3";
/// Its download size, as shown to the user. tests/test_windows_msi_installer.py
/// checks it against the catalog in src/lookpa/audio/local_speech.py.
pub const SPEECH_MODEL_SIZE: &str = "about 670 MB";

#[derive(Debug, PartialEq, Eq)]
pub enum ModelState {
    Ready,
    Missing,
    /// No clear answer (a brain without the speech packages, for one): start
    /// anyway and let the brain say what is wrong.
    Unknown,
}

/// Read `lookpa speech-model status`: "needs-runtime" when the speech packages
/// are missing, then "<spec> ready|missing" per model.
pub fn parse_model_status(output: &str) -> ModelState {
    let lines: Vec<&str> = output.lines().map(str::trim).collect();
    if lines.contains(&"needs-runtime") {
        return ModelState::Unknown;
    }
    let state = lines.iter().find_map(|l| l.strip_prefix(SPEECH_MODEL).map(str::trim));
    match state {
        Some("ready") => ModelState::Ready,
        Some("missing") => ModelState::Missing,
        _ => ModelState::Unknown,
    }
}

/// One line of `lookpa speech-model install`.
#[derive(Debug, PartialEq)]
pub enum InstallLine {
    /// 0 to 100.
    Percent(u32),
    Ready,
    Failed(String),
    Other,
}

pub fn parse_install_line(line: &str) -> InstallLine {
    let line = line.trim();
    if line == "ready" {
        return InstallLine::Ready;
    }
    if let Some(why) = line.strip_prefix("error ") {
        return InstallLine::Failed(why.trim().into());
    }
    match line.strip_prefix("progress ").and_then(|p| p.parse::<f64>().ok()) {
        Some(p) => InstallLine::Percent((p.clamp(0.0, 1.0) * 100.0).round() as u32),
        None => InstallLine::Other,
    }
}

pub fn ask_download() -> String {
    format!(
        "LookPa turns your speech into text on this PC. For that it needs a speech model, \
         downloaded once from huggingface.co ({SPEECH_MODEL_SIZE}).\n\n\
         Your voice is not sent anywhere for this.\n\nDownload it now?"
    )
}

pub fn download_failed(why: &str) -> String {
    format!(
        "The speech model was not downloaded.\n\n{why}\n\n\
         What to do: check that this PC is online and has 1 GB of free space, then choose Start again."
    )
}

/// The short reasons a start stopped, for the icon's tooltip and notification.
pub const NO_MODEL: &str = "LookPa needs its speech model to hear you. Choose Start to download it.";

pub fn no_program(plan: Plan) -> String {
    format!(
        "{} is not installed. Install it, sign in, then choose Start. Or pick another AI account.",
        plan.program()
    )
}

pub fn signed_out(plan: Plan) -> String {
    let name = plan.name();
    format!("{name} is signed out. Choose AI account > Sign in to {name}, then Start.")
}

pub fn ask_install(plan: Plan) -> String {
    let (name, program) = (plan.name(), plan.program());
    format!(
        "LookPa uses your {name} plan through {program}, and {program} is not installed on this PC.\n\n\
         1. Install {program}.\n\
         2. Click the LookPa icon and choose AI account > Sign in to {name}.\n\
         3. Choose Start again.\n\n\
         You can also choose another AI account in the LookPa menu.\n\nOpen the {program} install page now?"
    )
}

pub fn ask_sign_in(plan: Plan) -> String {
    let (name, program) = (plan.name(), plan.program());
    format!(
        "{program} is installed but not signed in with a {name} plan, so LookPa cannot plan anything yet.\n\n\
         A window opens where you sign in to {name} in your browser. When it is done, choose Start again.\n\n\
         Sign in now?"
    )
}

pub const WELCOME_BUTTONS: [&str; 2] = ["Start LookPa", "Later"];

/// Shown once, when there are no settings yet.
pub fn welcome(hotkey: &str, listen: Listen) -> String {
    let talk = match listen {
        Listen::PushToTalk => "Hold Right Ctrl, say what you want, and let go.",
        Listen::HandsFree => "Just say what you want. You do not need to hold a key.",
        Listen::Live => "Just talk. Live streams your voice and screen to Google while it is on.",
    };
    format!(
        "LookPa does things on this PC when you ask it to.\n\n\
         1. Choose Start LookPa. The first time, it asks which AI you use and downloads its speech model \
         ({SPEECH_MODEL_SIZE}).\n\
         2. {talk}\n\
         3. Press Esc twice to stop everything.\n\n\
         LookPa is the round icon next to the clock. To keep the icon visible, drag it from the ^ list onto \
         the taskbar. If you cannot find it, open LookPa again from the Start menu, or press {hotkey} to start \
         and stop."
    )
}

pub const ASK_MODE: &str = "How should LookPa help?\n\n\
    To let it work in one app's window only, close this and pick the app under Mode in the LookPa menu.";
pub const MODE_CHOICES: [&str; 3] = [
    "Do it for me (uses my mouse and keyboard)",
    "Show me where to click",
    "Not now",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_status_is_read_for_the_model_the_tray_uses() {
        let status = |s| format!("parakeet:v3 {s}\ncanary:180m-flash ready\n");
        assert_eq!(parse_model_status(&status("ready")), ModelState::Ready);
        assert_eq!(parse_model_status(&status("missing")), ModelState::Missing);
        assert_eq!(parse_model_status("parakeet:v3 missing\r\n"), ModelState::Missing);
    }

    #[test]
    fn no_clear_status_never_offers_a_download() {
        assert_eq!(
            parse_model_status("needs-runtime\nparakeet:v3 missing\n"),
            ModelState::Unknown
        );
        assert_eq!(parse_model_status("unavailable\n"), ModelState::Unknown);
        assert_eq!(parse_model_status(""), ModelState::Unknown);
        assert_eq!(
            parse_model_status("parakeet:v30 missing\n"),
            ModelState::Unknown,
            "another model"
        );
    }

    #[test]
    fn install_lines_are_progress_ready_or_a_reason() {
        assert_eq!(parse_install_line("progress 0.42"), InstallLine::Percent(42));
        assert_eq!(parse_install_line("progress 7"), InstallLine::Percent(100));
        assert_eq!(parse_install_line("ready\r\n"), InstallLine::Ready);
        assert_eq!(
            parse_install_line("error Download failed (ConnectError). Check your connection and try again."),
            InstallLine::Failed("Download failed (ConnectError). Check your connection and try again.".into())
        );
        assert_eq!(parse_install_line("progress x"), InstallLine::Other);
        assert_eq!(parse_install_line("a warning"), InstallLine::Other);
    }

    #[test]
    fn the_download_question_states_the_size_and_the_source() {
        let q = ask_download();
        assert!(q.contains(SPEECH_MODEL_SIZE) && q.contains("huggingface.co") && q.ends_with("Download it now?"));
        assert!(welcome("Ctrl+Shift+F8", Listen::PushToTalk).contains(SPEECH_MODEL_SIZE));
    }

    #[test]
    fn the_welcome_fits_the_way_the_user_talks_to_it() {
        let text = |l| welcome("Ctrl+Shift+F8", l);
        assert!(text(Listen::PushToTalk).contains("Hold Right Ctrl"));
        for l in [Listen::HandsFree, Listen::Live] {
            assert!(!text(l).contains("Right Ctrl"), "{l:?} needs no key");
        }
        for l in [Listen::PushToTalk, Listen::HandsFree, Listen::Live] {
            assert!(text(l).contains("To keep the icon visible, drag it from the ^ list onto the taskbar."));
        }
        assert_eq!(WELCOME_BUTTONS[0], "Start LookPa");
    }

    #[test]
    fn every_problem_says_what_to_do_next() {
        let plans = [Plan::Claude, Plan::ChatGpt];
        let short = plans.iter().flat_map(|p| [no_program(*p), signed_out(*p)]);
        for text in short.chain([NO_MODEL.to_string()]) {
            assert!(text.contains("Start"), "{text}");
            assert!(text.chars().count() <= 120, "fits the icon's tooltip: {text}");
        }
        assert!(download_failed("No internet.").contains("No internet."));
        assert!(ask_install(Plan::ChatGpt).contains("Install Codex"));
        assert!(
            !ask_sign_in(Plan::ChatGpt).contains("Claude"),
            "it names the account in use"
        );
    }
}
