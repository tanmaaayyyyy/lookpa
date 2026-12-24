//! Reading what the children wrote to their log files, to know when they are
//! ready and to explain a failure in plain words.

/// The brain prints this once it accepts connections.
pub const BRAIN_READY: &str = "brain listening on ws://";
/// The voice client prints this once it is connected and listening, in every
/// listening style ("voice: hold", "voice: hands-free", "voice: LIVE is on").
pub const CLIENT_READY: &str = "voice: ";

/// The client's consent dialog is open (its answer lines start "consent: accepted"
/// or end the run).
pub fn waiting_for_consent(log: &str) -> bool {
    contains_line(log, "consent: waiting") && !contains_line(log, "consent: accepted")
}

pub fn contains_line(log: &str, needle: &str) -> bool {
    log.lines().any(|l| l.contains(needle))
}

/// The last few non-empty lines, for a message.
pub fn tail(log: &str, lines: usize) -> String {
    let all: Vec<&str> = log.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let start = all.len().saturating_sub(lines);
    let text = all[start..].join(" / ");
    text.chars().take(300).collect()
}

/// Turn a child's last words into what the user should do.
pub fn explain(child: &str, log: &str) -> String {
    let lower = log.to_ascii_lowercase();
    if lower.contains("already in use") {
        return format!(
            "{child} stopped: the port is already in use by another program. Pick another port in tray.json or stop that program."
        );
    }
    if lower.contains("oauth session expired")
        || lower.contains("not logged in")
        || lower.contains("loggedin\": false")
        || lower.contains("please run /login")
        || lower.contains("signed out")
    {
        return format!("{child} stopped: your AI account is signed out. Choose AI account in the menu, then Sign in.");
    }
    let last = tail(log, 2);
    if last.is_empty() {
        format!("{child} stopped without saying why (see the log).")
    } else {
        format!("{child} stopped: {last}")
    }
}

/// `claude auth status` printed this: signed in, signed out, or unclear.
#[derive(Debug, PartialEq, Eq)]
pub enum SignIn {
    SignedIn,
    SignedOut,
    Unknown,
}

pub fn parse_auth_status(output: &str) -> SignIn {
    let compact: String = output.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.contains("\"loggedIn\":true") {
        SignIn::SignedIn
    } else if compact.contains("\"loggedIn\":false") {
        SignIn::SignedOut
    } else {
        SignIn::Unknown
    }
}

/// `codex login status` in words. Codex signed in with an API key is not a
/// ChatGPT plan, so the plan still needs its sign-in.
pub fn parse_codex_status(output: &str) -> SignIn {
    let text = output.to_ascii_lowercase();
    if text.contains("not logged in") || (text.contains("api key") && !text.contains("chatgpt")) {
        SignIn::SignedOut
    } else if text.contains("chatgpt") {
        SignIn::SignedIn
    } else {
        SignIn::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_is_a_line_the_child_printed() {
        let log = "brain python: x\nbrain listening on ws://127.0.0.1:8777/v1/session (provider=fake)\n";
        assert!(contains_line(log, BRAIN_READY));
        assert!(!contains_line("note: starting\n", BRAIN_READY));
    }

    #[test]
    fn a_port_clash_is_explained_as_one() {
        let msg = explain(
            "The brain",
            "error: port 8777 is already in use. Another brain may be running",
        );
        assert!(msg.contains("port is already in use"), "{msg}");
    }

    #[test]
    fn a_signed_out_planner_points_at_the_menu_item() {
        let msg = explain("The brain", "Failed to authenticate. OAuth session expired");
        assert!(msg.contains("AI account"), "{msg}");
    }

    #[test]
    fn codex_status_is_a_plan_only_with_a_chatgpt_sign_in() {
        assert_eq!(parse_codex_status("Logged in using ChatGPT\n"), SignIn::SignedIn);
        assert_eq!(parse_codex_status("Logged in using an API key - x"), SignIn::SignedOut);
        assert_eq!(parse_codex_status("Not logged in"), SignIn::SignedOut);
        assert_eq!(parse_codex_status("unknown command"), SignIn::Unknown);
    }

    #[test]
    fn other_failures_quote_the_last_lines() {
        let msg = explain("The voice client", "a\n\nno window of notepad is open\n");
        assert_eq!(msg, "The voice client stopped: a / no window of notepad is open");
        assert!(explain("The brain", "").contains("without saying why"));
    }

    #[test]
    fn auth_status_is_read_as_json_text() {
        assert_eq!(
            parse_auth_status("{\n  \"loggedIn\": true,\n  \"authMethod\": \"x\"\n}"),
            SignIn::SignedIn
        );
        assert_eq!(parse_auth_status("{\"loggedIn\":false}"), SignIn::SignedOut);
        assert_eq!(parse_auth_status("command not found"), SignIn::Unknown);
    }
}
