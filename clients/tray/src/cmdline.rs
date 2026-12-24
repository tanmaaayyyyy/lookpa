//! The command lines the tray starts: `lookpa serve ...` and
//! `lookpa-windows --voice ...` (or `--hands-free`, `--live`).
//!
//! Both children are hidden and have no console input, so nothing here may
//! lead to a console question. The voice client asks on its badge (talk key
//! yes, Esc no, silence no); the consents are checked here first.

use crate::settings::{Listen, Mode, Settings};
use lookpa_client_core::consent::Consent;
use lookpa_client_core::live;
use std::fmt;

#[derive(Debug, PartialEq, Eq)]
pub enum CmdError {
    /// Background mode needs an app window to work in.
    NoApp,
    /// Drive mode and the user has not accepted the consent text in the tray.
    NeedsConsent,
    /// An open microphone and the user has not accepted its text in the tray.
    NeedsListenConsent,
}

impl fmt::Display for CmdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CmdError::NoApp => f.write_str("Pick an app window first: Mode > Background, then the app."),
            CmdError::NeedsConsent => f.write_str("Drive mode needs your OK first."),
            CmdError::NeedsListenConsent => f.write_str("Listening without a key needs your OK first."),
        }
    }
}

/// Where the client reaches the tray's brain (loopback only).
pub fn brain_url(port: u16) -> String {
    format!("ws://127.0.0.1:{port}/v1/session")
}

/// How the tray runs the brain's Python. `-u` and `-X utf8` are flags and not
/// PYTHONUNBUFFERED and PYTHONIOENCODING because the installer's embeddable
/// Python ignores every PYTHON* variable, and the tray reads what is printed.
pub const PYTHON_FLAGS: [&str; 4] = ["-u", "-X", "utf8", "-B"];

/// Speech to text and the safety checker run on this PC. The brain's defaults
/// are cloud ones, which would send the voice and commands out on any OpenAI
/// key found in the environment.
const LOCAL_STT: &str = crate::setup::SPEECH_MODEL;
const LOCAL_DECIDER: &str = "local";
/// Live brings its own ears, and the brain refuses it while on-device speech
/// is set. The scripted recognizer hears nothing and sends nothing anywhere.
const NO_STT: &str = "fake:";

/// The consent text an open microphone needs; None for push to talk.
pub fn listen_consent(listen: Listen) -> Option<Consent> {
    match listen {
        Listen::PushToTalk => None,
        Listen::HandsFree => Some(Consent::hands_free()),
        Listen::Live => live::company(live::DEFAULT_PROVIDER).map(|(who, _)| Consent::live(who)),
    }
}

/// Arguments after the Python executable: [`PYTHON_FLAGS`], then `-m lookpa.cli serve ...`.
pub fn brain_args(s: &Settings) -> Vec<String> {
    let serve = ["-m", "lookpa.cli", "serve", "--host", "127.0.0.1", "--port"];
    let mut args: Vec<String> = PYTHON_FLAGS.iter().chain(&serve).map(|a| a.to_string()).collect();
    args.push(s.port.to_string());
    let stt = if s.listen == Listen::Live { NO_STT } else { LOCAL_STT };
    args.extend(["--stt", stt, "--decider", LOCAL_DECIDER].map(String::from));
    if !s.planner.is_empty() {
        args.extend(["--provider".into(), s.planner.clone()]);
    }
    args
}

/// Arguments of `lookpa-windows`. `drive_consent_accepted` is true only when
/// the user has accepted the consent text (in the tray or on a console before);
/// `listen_consent_accepted` is the same for [`listen_consent`].
pub fn client_args(
    s: &Settings,
    drive_consent_accepted: bool,
    listen_consent_accepted: bool,
) -> Result<Vec<String>, CmdError> {
    if s.listen != Listen::PushToTalk && !listen_consent_accepted {
        return Err(CmdError::NeedsListenConsent);
    }
    let listen: &[&str] = match s.listen {
        Listen::PushToTalk => &["--voice"],
        Listen::HandsFree => &["--hands-free"],
        Listen::Live => &["--live", "--live-consent", "--live-provider", live::DEFAULT_PROVIDER],
    };
    let mut args: Vec<String> = listen.iter().map(|a| a.to_string()).collect();
    args.extend(["--brain".into(), brain_url(s.port)]);
    match s.mode {
        Mode::Background => {
            let app = s.app.as_deref().filter(|a| !a.is_empty()).ok_or(CmdError::NoApp)?;
            args.extend(["--mode".into(), "background".into(), "--private".into(), app.into()]);
        }
        // Guide shows the full screen to the brain (like the default), draws on it and acts on nothing.
        Mode::Guide => args.extend(["--mode".into(), "guide".into()]),
        Mode::Drive => {
            if !drive_consent_accepted {
                return Err(CmdError::NeedsConsent);
            }
            args.extend(["--mode".into(), "drive".into(), "--drive-consent".into()]);
        }
    }
    Ok(args)
}

/// Does this planner spec use the user's Claude plan (so sign-in matters)?
pub fn uses_claude_plan(planner: &str) -> bool {
    let vendor = planner.split(':').next().unwrap_or("");
    matches!(vendor, "claude-cli" | "claude-code")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn background(app: &str) -> Settings {
        Settings {
            app: Some(app.into()),
            ..Settings::default()
        }
    }

    #[test]
    fn the_brain_listens_on_loopback_on_the_chosen_port() {
        let a = brain_args(&Settings {
            port: 8801,
            planner: String::new(),
            ..Settings::default()
        });
        assert_eq!(a[..7], ["-u", "-X", "utf8", "-B", "-m", "lookpa.cli", "serve"]);
        let at = |flag: &str| a.iter().position(|x| x == flag).map(|i| a[i + 1].as_str());
        assert_eq!(at("--host"), Some("127.0.0.1"));
        assert_eq!(at("--port"), Some("8801"));
        assert_eq!(at("--stt"), Some("parakeet:v3"), "the voice stays on this PC");
        assert_eq!(at("--decider"), Some("local"));
        assert_eq!(at("--provider"), None, "no planner chosen: the brain's config decides");
    }

    #[test]
    fn a_chosen_planner_is_one_provider_argument() {
        let a = brain_args(&Settings {
            planner: "claude-cli:sonnet".into(),
            ..Settings::default()
        });
        assert_eq!(a[a.len() - 2..], ["--provider", "claude-cli:sonnet"]);
    }

    #[test]
    fn background_mode_binds_the_chosen_app_and_never_passes_consent() {
        let a = client_args(&background("notepad"), true, false).unwrap();
        assert_eq!(a[0], "--voice");
        assert!(a.windows(2).any(|w| w == ["--private", "notepad"]));
        assert!(a.windows(2).any(|w| w == ["--mode", "background"]));
        assert!(!a.iter().any(|x| x == "--drive-consent"));
        assert!(a.windows(2).any(|w| w == ["--brain", "ws://127.0.0.1:8777/v1/session"]));
    }

    #[test]
    fn background_mode_without_an_app_is_an_error_not_full_screen() {
        assert_eq!(client_args(&Settings::default(), true, false), Err(CmdError::NoApp));
        assert_eq!(client_args(&background(""), true, false), Err(CmdError::NoApp));
    }

    #[test]
    fn drive_never_gets_the_consent_flag_before_the_user_accepted() {
        let drive = Settings {
            mode: Mode::Drive,
            ..Settings::default()
        };
        assert_eq!(client_args(&drive, false, false), Err(CmdError::NeedsConsent));
        let a = client_args(&drive, true, false).unwrap();
        assert!(a.iter().any(|x| x == "--drive-consent"));
        assert!(a.windows(2).any(|w| w == ["--mode", "drive"]));
    }

    #[test]
    fn guide_mode_needs_no_app_and_no_consent_and_never_acts() {
        let guide = Settings {
            mode: Mode::Guide,
            ..Settings::default()
        };
        let a = client_args(&guide, false, false).unwrap();
        assert!(a.windows(2).any(|w| w == ["--mode", "guide"]));
        assert!(!a.iter().any(|x| x == "--drive-consent" || x == "--private"));
        assert!(a.iter().any(|x| x == "--voice"));
    }

    #[test]
    fn the_client_is_always_voice_so_questions_use_the_badge_not_a_console() {
        for (s, ok) in [
            (background("notepad"), true),
            (
                Settings {
                    mode: Mode::Drive,
                    ..Settings::default()
                },
                true,
            ),
        ] {
            let a = client_args(&s, ok, false).unwrap();
            assert!(a.iter().any(|x| x == "--voice"));
            assert!(!a.iter().any(|x| x == "--text" || x == "--fake"));
        }
    }

    #[test]
    fn an_open_microphone_needs_its_own_consent() {
        for (listen, flag) in [(Listen::HandsFree, "--hands-free"), (Listen::Live, "--live")] {
            let s = Settings {
                listen,
                ..background("notepad")
            };
            assert_eq!(client_args(&s, true, false), Err(CmdError::NeedsListenConsent));
            let a = client_args(&s, false, true).unwrap();
            assert_eq!(a[0], flag);
            assert!(!a.iter().any(|x| x == "--voice"));
            assert_eq!(a.iter().any(|x| x == "--live-consent"), listen == Listen::Live);
            lookpa_client_core::runner::parse_args(&a).expect("the client takes this command line");
        }
        assert!(listen_consent(Listen::PushToTalk).is_none());
        assert_eq!(listen_consent(Listen::Live), Some(Consent::live("Google")));
    }

    #[test]
    fn hands_free_stays_on_this_pc_and_live_transcribes_nowhere_else() {
        let stt = |listen| {
            let a = brain_args(&Settings {
                listen,
                ..Settings::default()
            });
            let i = a.iter().position(|x| x == "--stt").unwrap();
            assert!(a.windows(2).any(|w| w == ["--decider", "local"]));
            a[i + 1].clone()
        };
        assert_eq!(stt(Listen::HandsFree), "parakeet:v3");
        assert_eq!(stt(Listen::Live), "fake:");
    }

    #[test]
    fn only_the_claude_plan_providers_need_a_sign_in() {
        assert!(uses_claude_plan("claude-cli:sonnet") && uses_claude_plan("claude-code:haiku"));
        assert!(!uses_claude_plan("chatgpt") && !uses_claude_plan("") && !uses_claude_plan("fake"));
    }
}
