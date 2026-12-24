//! The tray's state and how events change it. Pure, so it is tested without a window.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayState {
    Idle,
    Starting,
    Running,
    /// The last start or run failed; the text says why and what to do.
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    StartRequested,
    /// Both children are up and the brain answers.
    Launched,
    StartFailed(String),
    /// A child stopped by itself while running, and not on purpose.
    ChildExited(String),
    /// The voice client ended the way it should (Esc twice, or Live's time limit).
    Finished,
    StopRequested,
}

pub fn next(state: &TrayState, event: &Event) -> TrayState {
    use TrayState::*;
    match (state, event) {
        (Idle | Error(_), Event::StartRequested) => Starting,
        (Starting, Event::Launched) => Running,
        (Starting, Event::StartFailed(why)) => Error(why.clone()),
        (Running, Event::ChildExited(why)) => Error(why.clone()),
        (Starting | Running | Error(_), Event::StopRequested) | (Running, Event::Finished) => Idle,
        // Anything else is stale (a late result of a start the user cancelled).
        (other, _) => other.clone(),
    }
}

/// What it means that a child is gone. The voice client ends with code 0 only
/// when it was told to stop; the brain never ends by itself.
pub fn ended(child: &str, is_client: bool, code: Option<i32>, log: &str) -> Event {
    match code {
        Some(0) if is_client => Event::Finished,
        // Windows ends a crashed program with an 0xC... code and no last words.
        Some(c) if (c as u32) >> 28 == 0xC => Event::ChildExited(format!(
            "{child} crashed (code {:08X}). Choose Start to go on.",
            c as u32
        )),
        _ => Event::ChildExited(crate::logs::explain(child, log)),
    }
}

/// What the start/stop hotkey and the first menu item do in this state.
pub fn toggle(state: &TrayState) -> Event {
    match state {
        TrayState::Idle | TrayState::Error(_) => Event::StartRequested,
        TrayState::Starting | TrayState::Running => Event::StopRequested,
    }
}

impl TrayState {
    pub fn is_active(&self) -> bool {
        matches!(self, TrayState::Starting | TrayState::Running)
    }

    /// Icon tooltip (Windows cuts it at 127 characters).
    pub fn tooltip(&self) -> String {
        let text = match self {
            TrayState::Idle => "LookPa: idle".to_string(),
            TrayState::Starting => "LookPa: starting...".to_string(),
            TrayState::Running => "LookPa: running".to_string(),
            TrayState::Error(why) => format!("LookPa: {why}"),
        };
        text.chars().take(120).collect()
    }

    pub fn menu_label(&self) -> &'static str {
        if self.is_active() { "Stop" } else { "Start" }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_error_can_be_cleared() {
        let signed_out = TrayState::Error("ChatGPT is signed out.".into());
        assert_eq!(next(&signed_out, &Event::StopRequested), TrayState::Idle);
    }
    use TrayState::*;

    #[test]
    fn start_goes_through_starting_to_running() {
        let s = next(&Idle, &Event::StartRequested);
        assert_eq!(s, Starting);
        assert_eq!(next(&s, &Event::Launched), Running);
    }

    #[test]
    fn a_failed_start_is_an_error_that_can_be_retried() {
        let s = next(&Starting, &Event::StartFailed("port 8777 is in use".into()));
        assert_eq!(s, Error("port 8777 is in use".into()));
        assert_eq!(next(&s, &Event::StartRequested), Starting);
    }

    #[test]
    fn a_child_dying_while_running_is_an_error() {
        assert_eq!(
            next(&Running, &Event::ChildExited("the brain stopped".into())),
            Error("the brain stopped".into())
        );
    }

    #[test]
    fn esc_twice_is_a_normal_stop_whatever_the_log_ends_with() {
        for log in [
            "stopped: Esc pressed twice\n",
            "stopped: Esc pressed twice\nlog: confirm true\n",
        ] {
            let e = ended("The voice client", true, Some(0), log);
            assert_eq!(next(&Running, &e), Idle);
        }
        assert_eq!(next(&Idle, &Event::Finished), Idle, "late");
    }

    #[test]
    fn a_crash_or_a_failure_still_shows_an_error() {
        let error = |e: &Event| matches!(next(&Running, e), Error(_));
        let crash = ended(
            "The voice client",
            true,
            Some(0xC000_0005_u32 as i32),
            "microphone off\n",
        );
        assert!(
            error(&crash) && format!("{crash:?}").contains("crashed (code C0000005)"),
            "{crash:?}"
        );
        assert!(error(&ended(
            "The voice client",
            true,
            Some(1),
            "error: no microphone\n"
        )));
        assert!(error(&ended("The voice client", true, None, "")));
        assert!(
            error(&ended("The brain", false, Some(0), "")),
            "the brain never ends by itself"
        );
    }

    #[test]
    fn stop_always_ends_idle_from_an_active_state() {
        assert_eq!(next(&Starting, &Event::StopRequested), Idle);
        assert_eq!(next(&Running, &Event::StopRequested), Idle);
    }

    #[test]
    fn late_results_of_a_cancelled_start_change_nothing() {
        assert_eq!(next(&Idle, &Event::Launched), Idle);
        assert_eq!(next(&Idle, &Event::StartFailed("x".into())), Idle);
        assert_eq!(next(&Idle, &Event::ChildExited("x".into())), Idle);
        assert_eq!(next(&Running, &Event::StartRequested), Running);
        assert_eq!(next(&Starting, &Event::StartRequested), Starting);
    }

    #[test]
    fn the_hotkey_starts_when_stopped_and_stops_when_active() {
        assert_eq!(toggle(&Idle), Event::StartRequested);
        assert_eq!(toggle(&Error("x".into())), Event::StartRequested);
        assert_eq!(toggle(&Starting), Event::StopRequested);
        assert_eq!(toggle(&Running), Event::StopRequested);
    }

    #[test]
    fn the_tooltip_fits_the_windows_limit() {
        assert!(Error("x".repeat(500)).tooltip().chars().count() <= 120);
        assert_eq!(Running.menu_label(), "Stop");
        assert_eq!(Idle.menu_label(), "Start");
    }
}
