//! What a new user may still need before the first start: the speech model
//! (downloaded once, only after a yes) and Claude Code. The texts and the
//! reading of what the helpers print are here, so they test without a window.

/// The speech model the tray's brain uses (`cmdline::brain_args`).
pub const SPEECH_MODEL: &str = "parakeet:v3";
/// Its download size, as shown to the user. tests/test_windows_msi_installer.py
/// checks it against the catalog in src/lookpa/audio/local_speech.py.
pub const SPEECH_MODEL_SIZE: &str = "about 670 MB";
/// Where Claude Code's own install instructions are.
pub const CLAUDE_SETUP_URL: &str = "https://code.claude.com/docs/en/setup";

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
pub const NO_CLAUDE: &str =
    "Claude Code is not installed. Install it, sign in, then choose Start. Or pick another planner in the menu.";
pub const SIGNED_OUT: &str = "Claude is signed out. Use \"Sign in with Claude\" in the menu, then Start.";

pub const ASK_INSTALL_CLAUDE: &str = "LookPa uses Claude Code to work out what to do, and it is not installed on this PC.\n\n\
    1. Install Claude Code (needs a Claude plan).\n\
    2. Click the LookPa icon and choose \"Sign in with Claude\".\n\
    3. Choose Start again.\n\n\
    You can also choose another planner in the LookPa menu.\n\nOpen the Claude Code install page now?";

pub const ASK_SIGN_IN: &str = "Claude Code is installed but not signed in, so LookPa cannot plan anything yet.\n\n\
    A window opens where you sign in to Claude in your browser. When it is done, choose Start again.\n\n\
    Sign in now?";

/// Shown once, when there are no settings yet.
pub fn welcome(hotkey: &str) -> String {
    format!(
        "LookPa is the round icon next to the clock. If you do not see it, click the ^ arrow there.\n\n\
         1. Click the icon. Under Mode, pick the app window LookPa may work in, or Guide to be shown where to click.\n\
         2. Choose Start, or press {hotkey}. The first time, LookPa asks to download its speech model \
         ({SPEECH_MODEL_SIZE}).\n\
         3. Hold Right Ctrl, say what you want, and let go.\n\n\
         Esc twice stops everything.\n\n\
         LookPa needs Claude Code, installed and signed in, unless you pick another planner in the menu."
    )
}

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
        assert!(welcome("Ctrl+Shift+F8").contains(SPEECH_MODEL_SIZE));
    }

    #[test]
    fn every_problem_says_what_to_do_next() {
        for text in [NO_MODEL, NO_CLAUDE, SIGNED_OUT] {
            assert!(text.contains("Start"), "{text}");
            assert!(text.chars().count() <= 120, "fits the icon's tooltip: {text}");
        }
        assert!(download_failed("No internet.").contains("No internet."));
        assert!(ASK_INSTALL_CLAUDE.contains("Install Claude Code") && ASK_SIGN_IN.contains("sign in"));
    }
}
