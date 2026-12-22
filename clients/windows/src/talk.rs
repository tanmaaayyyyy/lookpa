//! The push-to-talk key (`--voice`, `--talk-key NAME`), pure.
//!
//! The low-level keyboard hook (`win::monitor`) routes the talk key away from
//! the session's user events, so holding it never counts as a takeover, and
//! swallows it, so it never reaches the focused app (F5 would insert the date
//! in Notepad, F1 opens help). Only keys that type nothing and are no common
//! shortcut part may be chosen; Esc stays the stop key.

use freefall_client_core::safety::{UserEvent, UserEventKind};
use freefall_client_core::voice::TalkEdge;

use crate::hooks::{WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP};
use crate::keys::EXTRA_INFO;

/// Right Ctrl: on almost every keyboard, types nothing, and alone it is no
/// shortcut. Esc (stop) and the left-hand modifiers stay free.
pub const DEFAULT_TALK_KEY: &str = "rctrl";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TalkKeySpec {
    /// Virtual-key code as the low-level hook reports it.
    pub vk: u32,
    /// In words, for the console.
    pub name: String,
}

const NAMED: [(&[&str], u32, &str); 7] = [
    (&["rctrl", "rightctrl", "right-ctrl", "rcontrol"], 0xA3, "Right Ctrl"),
    (&["ralt", "rightalt", "right-alt", "altgr"], 0xA5, "Right Alt"),
    (&["rshift", "rightshift", "right-shift"], 0xA1, "Right Shift"),
    (&["scrolllock", "scroll-lock", "scroll"], 0x91, "Scroll Lock"),
    (&["pause", "break"], 0x13, "Pause"),
    (&["insert", "ins"], 0x2D, "Insert"),
    (&["menu", "apps", "context-menu"], 0x5D, "Menu"),
];

/// The talk key for `--talk-key NAME` (None: Right Ctrl).
pub fn parse(name: Option<&str>) -> Result<TalkKeySpec, String> {
    let raw = name.unwrap_or(DEFAULT_TALK_KEY).trim().to_ascii_lowercase();
    if matches!(raw.as_str(), "esc" | "escape") {
        return Err("Esc is the stop key (press it twice); pick another --talk-key".into());
    }
    if let Some((_, vk, words)) = NAMED.iter().find(|(names, _, _)| names.contains(&raw.as_str())) {
        return Ok(TalkKeySpec {
            vk: *vk,
            name: (*words).to_string(),
        });
    }
    if let Some(n) = raw.strip_prefix('f').and_then(|n| n.parse::<u32>().ok())
        && (1..=24).contains(&n)
    {
        return Ok(TalkKeySpec {
            vk: 0x70 + n - 1,
            name: format!("F{n}"),
        });
    }
    Err(format!(
        "unknown --talk-key {raw:?}: use rctrl (default), ralt, rshift, f1-f24, scrolllock, pause, insert or menu"
    ))
}

/// Whether a low-level keyboard event is the user's talk key. It is also the
/// "yes" to a Drive question, so only a physical press counts: the agent's own
/// input (tagged) never does, nor does any synthesized press (`injected`, e.g.
/// the On-Screen Keyboard the agent could open and hover). `talk_vk` 0 means
/// no talk key.
pub fn is_talk_key(vk: u32, extra: usize, injected: bool, talk_vk: u32) -> bool {
    talk_vk != 0 && vk == talk_vk && extra != EXTRA_INFO && !injected
}

/// A hook message to "down" (true) or "up" (false); Alt+key comes as SYS.
pub fn pressed(wparam: u32) -> Option<bool> {
    match wparam {
        WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
        WM_KEYUP | WM_SYSKEYUP => Some(false),
        _ => None,
    }
}

/// The user's answer to a confirmation in voice mode, from what the keys did:
/// Esc or a click on the Stop button is no (and wins over a yes in the same
/// batch), a talk key press is yes, anything else is no answer yet.
pub fn key_answer(edges: &[TalkEdge], events: &[UserEvent]) -> Option<bool> {
    if events.iter().any(|e| {
        matches!(
            e.kind,
            UserEventKind::KeyDown { escape: true } | UserEventKind::StopButton
        )
    }) {
        return Some(false);
    }
    edges.contains(&TalkEdge::Down).then_some(true)
}

/// A question that stays open while the session goes on (hands-free, Live).
/// It sees every key before the session does and answers with [`key_answer`].
#[derive(Debug, Default)]
pub struct Question {
    open: bool,
    answer: Option<bool>,
}

impl Question {
    /// The caller has thrown away the presses from before the question.
    pub fn open(&mut self) {
        *self = Question {
            open: true,
            answer: None,
        };
    }

    pub fn close(&mut self) {
        *self = Question::default();
    }

    /// The first answer given since [`Question::open`].
    pub fn answer(&self) -> Option<bool> {
        self.answer
    }

    /// Take in what the keys and the mouse did; returns what the session gets.
    /// While a question is open that is only what stops: Esc (twice still
    /// ends everything) and the Stop button. Reaching for the answer is no
    /// takeover, as with the push-to-talk question.
    pub fn feed(&mut self, edges: &[TalkEdge], events: Vec<UserEvent>) -> Vec<UserEvent> {
        if !self.open {
            return events;
        }
        self.answer = self.answer.or_else(|| key_answer(edges, &events));
        events
            .into_iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    UserEventKind::KeyDown { escape: true } | UserEventKind::StopButton
                )
            })
            .collect()
    }
}

/// Turns the microphone off and on in the open-microphone modes. Not the
/// "yes" key, so muting can never approve anything.
pub const MUTE_KEY_NAME: &str = "Ctrl+Shift+F9";
const VK_F9: u32 = 0x78;

/// What a keyboard event means for the mute hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuteHit {
    /// Not part of it.
    Other,
    /// Ctrl or Shift alone: no takeover yet, the key that follows decides.
    Modifier,
    /// The hotkey was pressed; swallow it.
    Press,
    /// Its auto-repeat or release; swallow it.
    Swallow,
}

/// Ctrl+Shift+F9 from low-level keyboard events. Physical presses only: the
/// agent must not be able to open the microphone.
#[derive(Debug, Default)]
pub struct MuteKey {
    /// Left and right Shift and Ctrl (0xA0 to 0xA3), one bit each.
    mods: u8,
    held: bool,
}

impl MuteKey {
    pub fn on_key(&mut self, vk: u32, down: bool, extra: usize, injected: bool) -> MuteHit {
        if injected || extra == EXTRA_INFO {
            return MuteHit::Other;
        }
        if (0xA0..=0xA3).contains(&vk) {
            let bit = 1 << (vk - 0xA0);
            self.mods = if down { self.mods | bit } else { self.mods & !bit };
            return MuteHit::Modifier;
        }
        if vk != VK_F9 {
            return MuteHit::Other;
        }
        let both = self.mods & 0b0011 != 0 && self.mods & 0b1100 != 0;
        match (down, self.held) {
            (true, false) if both => {
                self.held = true;
                MuteHit::Press
            }
            (true, true) => MuteHit::Swallow,
            (false, true) => {
                self.held = false;
                MuteHit::Swallow
            }
            _ => MuteHit::Other,
        }
    }

    /// Windows says the modifiers are up (their release was not seen, e.g. on
    /// the lock screen): forget them and the press.
    pub fn reset(&mut self) {
        *self = MuteKey::default();
    }
}

/// The badge's question: short enough for the bar.
pub fn ask_label(summary: &str, key_name: &str) -> String {
    const MAX: usize = 48;
    let short: String = if summary.chars().count() > MAX {
        summary.chars().take(MAX - 3).chain("...".chars()).collect()
    } else {
        summary.to_string()
    };
    format!("Allow: {short}?  {key_name} = yes, Esc = no")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(escape: bool) -> UserEvent {
        UserEvent {
            kind: UserEventKind::KeyDown { escape },
            tag: 0,
            t: 0.0,
        }
    }

    #[test]
    fn the_talk_key_says_yes_and_esc_says_no() {
        assert_eq!(key_answer(&[], &[]), None);
        assert_eq!(
            key_answer(&[TalkEdge::Up], &[key(false)]),
            None,
            "other keys answer nothing"
        );
        assert_eq!(key_answer(&[TalkEdge::Down], &[]), Some(true));
        assert_eq!(key_answer(&[TalkEdge::Down], &[key(true)]), Some(false), "Esc wins");
        assert_eq!(key_answer(&[], &[key(true)]), Some(false));
        let stop = UserEvent {
            kind: UserEventKind::StopButton,
            tag: 0,
            t: 0.0,
        };
        assert_eq!(key_answer(&[], &[stop]), Some(false), "the Stop button is no");
        assert_eq!(key_answer(&[TalkEdge::Down], &[stop]), Some(false), "and wins over yes");
        let label = ask_label(&"x".repeat(80), "Right Alt");
        assert!(label.starts_with("Allow: xxx") && label.contains("...?  Right Alt = yes, Esc = no"));
        assert_eq!(ask_label("press del", "F9"), "Allow: press del?  F9 = yes, Esc = no");
    }

    #[test]
    fn an_open_question_takes_only_a_key_and_lets_every_stop_through() {
        let of = |kind| UserEvent { kind, tag: 0, t: 0.0 };
        let mut q = Question::default();
        let all = vec![key(false), of(UserEventKind::MouseDown)];
        assert_eq!(
            q.feed(&[TalkEdge::Down], all.clone()).len(),
            2,
            "no question: all goes on"
        );
        assert_eq!(q.answer(), None, "a press before the question is no yes");
        q.open();
        assert!(
            q.feed(&[TalkEdge::Up], all).is_empty(),
            "reaching for the key is no takeover"
        );
        assert_eq!(q.answer(), None);
        let stop = q.feed(&[], vec![of(UserEventKind::StopButton)]);
        assert_eq!(stop.len(), 1, "the Stop button works during a question");
        assert_eq!(
            q.feed(&[], vec![key(true)]).len(),
            1,
            "Esc still counts toward Esc twice"
        );
        assert_eq!(q.answer(), Some(false));
        q.feed(&[TalkEdge::Down], vec![]);
        assert_eq!(q.answer(), Some(false), "the first answer stands");
        q.open();
        q.feed(&[TalkEdge::Down], vec![]);
        assert_eq!(q.answer(), Some(true));
        q.close();
        assert_eq!(q.answer(), None);
    }

    #[test]
    fn the_mute_hotkey_is_one_physical_press_of_all_three_keys() {
        let mut m = MuteKey::default();
        assert_eq!(m.on_key(VK_F9, true, 0, false), MuteHit::Other, "F9 alone is the app's");
        assert_eq!(m.on_key(VK_F9, false, 0, false), MuteHit::Other);
        assert_eq!(m.on_key(0xA2, true, 0, false), MuteHit::Modifier);
        assert_eq!(m.on_key(VK_F9, true, 0, false), MuteHit::Other, "Ctrl+F9 is the app's");
        m.on_key(VK_F9, false, 0, false);
        m.on_key(0xA1, true, 0, false);
        assert_eq!(m.on_key(VK_F9, true, 0, true), MuteHit::Other, "injected");
        assert_eq!(m.on_key(VK_F9, true, EXTRA_INFO, false), MuteHit::Other, "the agent");
        assert_eq!(m.on_key(VK_F9, true, 0, false), MuteHit::Press);
        assert_eq!(m.on_key(VK_F9, true, 0, false), MuteHit::Swallow, "auto-repeat");
        m.on_key(0xA2, false, 0, false);
        assert_eq!(m.on_key(VK_F9, false, 0, false), MuteHit::Swallow, "its release");
        assert_eq!(m.on_key(VK_F9, true, 0, false), MuteHit::Other, "Ctrl is up");
        let mut agent = MuteKey::default();
        agent.on_key(0xA2, true, EXTRA_INFO, true);
        agent.on_key(0xA0, true, EXTRA_INFO, true);
        assert_eq!(
            agent.on_key(VK_F9, true, 0, false),
            MuteHit::Other,
            "its Ctrl+Shift do not count"
        );
    }

    #[test]
    fn right_ctrl_by_default_and_names_are_forgiving() {
        assert_eq!(
            parse(None).unwrap(),
            TalkKeySpec {
                vk: 0xA3,
                name: "Right Ctrl".into()
            }
        );
        assert_eq!(parse(Some(" Right-Ctrl ")).unwrap().vk, 0xA3);
        assert_eq!(
            parse(Some("F9")).unwrap(),
            TalkKeySpec {
                vk: 0x78,
                name: "F9".into()
            }
        );
        assert_eq!(parse(Some("f24")).unwrap().vk, 0x87);
        assert_eq!(parse(Some("scrolllock")).unwrap().name, "Scroll Lock");
    }

    #[test]
    fn esc_typing_keys_and_left_modifiers_are_refused() {
        assert!(parse(Some("esc")).unwrap_err().contains("stop key"));
        assert!(parse(Some("Escape")).is_err());
        for bad in ["space", "a", "enter", "lctrl", "ctrl", "win", "f0", "f25", "tab", ""] {
            assert!(parse(Some(bad)).is_err(), "{bad} refused");
        }
    }

    #[test]
    fn only_the_users_own_talk_key_is_routed_away() {
        assert!(is_talk_key(0xA3, 0, false, 0xA3));
        assert!(
            !is_talk_key(0xA3, EXTRA_INFO, true, 0xA3),
            "the agent's own key press is not a talk press"
        );
        assert!(
            !is_talk_key(0xA3, 0, true, 0xA3),
            "a synthesized press (On-Screen Keyboard, another program) is no yes"
        );
        assert!(!is_talk_key(0xA2, 0, false, 0xA3), "left Ctrl is not the talk key");
        assert!(!is_talk_key(0xA3, 0, false, 0), "no voice mode, no talk key");
        assert!(!is_talk_key(0x1B, 0, false, 0xA3), "Esc always reaches the session");
        assert_eq!(pressed(WM_SYSKEYDOWN), Some(true), "Right Alt comes as a system key");
        assert_eq!(pressed(WM_KEYUP), Some(false));
        assert_eq!(pressed(0x0200), None);
    }
}
