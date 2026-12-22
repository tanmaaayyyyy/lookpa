//! First-run consent, one screen and one remembered yes per kind: Drive mode
//! (real mouse and keys), hands-free listening (an open microphone) and Live
//! (voice and screen streamed to a paid service, asked per company).
//!
//! The flag (`--drive-consent`, `--live-consent`) says the user wants it; the
//! screen makes sure they read what it means once. A yes is remembered in a small marker file
//! (`FREEFALL_HOME`, else `%LOCALAPPDATA%\Freefall`, else `~/.freefall`).
//! Anything but an explicit yes, or no console input, is a no.

use std::path::{Path, PathBuf};

const MARKER_FILE: &str = "drive-consent-v1";

/// One thing the user agrees to, once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consent {
    /// The file that remembers the yes.
    pub marker: String,
    /// "Drive mode", as the question names it.
    pub name: String,
    pub screen: String,
}

impl Consent {
    pub fn drive() -> Self {
        Consent {
            marker: MARKER_FILE.into(),
            name: "Drive mode".into(),
            screen: SCREEN.into(),
        }
    }

    pub fn hands_free() -> Self {
        Consent {
            marker: "hands-free-consent-v1".into(),
            name: "hands-free listening".into(),
            screen: HANDS_FREE_SCREEN.into(),
        }
    }

    /// Live with `company` ("Google"): agreeing to one is no yes to another.
    pub fn live(company: &str) -> Self {
        Consent {
            marker: format!("live-consent-v1-{}", company.to_ascii_lowercase()),
            name: format!("Live mode with {company}"),
            screen: live_screen(company),
        }
    }

    pub fn path(&self) -> Option<PathBuf> {
        Some(home()?.join(&self.marker))
    }

    pub fn given(&self) -> bool {
        self.path().is_some_and(|p| p.exists())
    }

    /// Ask on this console unless the user agreed before.
    pub fn ensure_console(&self) -> Result<(), String> {
        self.ensure(
            self.path().as_deref(),
            &mut || {
                let mut line = String::new();
                match std::io::stdin().read_line(&mut line) {
                    Ok(0) | Err(_) => None,
                    Ok(_) => Some(line),
                }
            },
            &mut |text| eprintln!("{text}"),
        )
    }

    /// Ok when the user has agreed, now or before. `read_line` returns the
    /// typed line, None at end of input.
    pub fn ensure(
        &self,
        marker: Option<&Path>,
        read_line: &mut dyn FnMut() -> Option<String>,
        say: &mut dyn FnMut(&str),
    ) -> Result<(), String> {
        if marker.is_some_and(Path::exists) {
            return Ok(());
        }
        say(&self.screen);
        say(&format!(
            "Type yes + Enter to allow {}, anything else to cancel:",
            self.name
        ));
        let agreed = read_line().is_some_and(|l| l.trim().eq_ignore_ascii_case("yes"));
        if !agreed {
            return Err(format!("{} was not allowed", self.name));
        }
        if let Some(path) = marker {
            let saved = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(path, "agreed\n"));
            if let Err(e) = saved {
                say(&format!(
                    "(could not remember this answer: {e}; you will be asked again next time)"
                ));
            }
        }
        Ok(())
    }
}

const HANDS_FREE_SCREEN: &str = "\
Hands-free listening: the microphone stays open.
  - Everything said near this PC is turned into text on this PC. No audio leaves it.
  - The text becomes a request: it goes to the planner you chose, with your screen
    (or the one app you picked). Other people's speech and a TV count too.
  - The badge at the top shows when the microphone is open. Ctrl+Shift+F9 turns it off and on.
  - Say \"stop\", press Esc twice or click Stop to stop what it is doing.
  - Before it sends, deletes or pays, it asks for a key press. Saying yes does nothing.";

fn live_screen(company: &str) -> String {
    format!(
        "\
Live mode: your voice and your screen are streamed to {company}, and it costs money.
  - While the badge says LIVE, the microphone and about one picture of your screen a second
    (or of the one app you picked) go to {company}, including anything private on it.
  - {company} bills your API key for it, by use. Longer sessions cost more per minute.
  - On a free API plan the company may use what it receives to improve its products.
  - It stops by itself after a quiet time and at a maximum length. The badge shows the time.
  - Ctrl+Shift+F9 turns the microphone off and on. Esc twice or the Stop button ends it.
  - Before it sends, deletes or pays, it asks for a key press. Saying yes does nothing."
    )
}

fn home() -> Option<PathBuf> {
    std::env::var_os("FREEFALL_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Freefall")))
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".freefall")))
}

/// What the user is agreeing to.
pub const SCREEN: &str = "\
Drive mode: Freefall will control this computer.
  - It moves the real mouse and presses real keys in whatever window is in front.
  - Touch the mouse or any key and it stops at once and lets go of every key it holds.
  - Press Esc twice to stop everything.
  - Before it sends, deletes or pays, it asks you first; no answer means no.
  - What is on your screen goes to the brain you connected to (see the line above).
  - Do not use it on windows you cannot afford to lose work in.";

/// Where the Drive marker lives, if this machine gives us a place.
pub fn marker_path() -> Option<PathBuf> {
    Consent::drive().path()
}

/// [`Consent::ensure`] for Drive mode.
pub fn ensure(
    marker: Option<&Path>,
    read_line: &mut dyn FnMut() -> Option<String>,
    say: &mut dyn FnMut(&str),
) -> Result<(), String> {
    Consent::drive().ensure(marker, read_line, say)
}

/// [`ensure`] on the real console and the real marker.
pub fn ensure_console() -> Result<(), String> {
    Consent::drive().ensure_console()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("freefall-consent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_typed_yes_is_remembered_and_not_asked_again() {
        let dir = scratch("yes");
        let marker = dir.join(MARKER_FILE);
        let mut said = Vec::new();
        ensure(Some(&marker), &mut || Some(" YES \n".into()), &mut |t| {
            said.push(t.to_string())
        })
        .unwrap();
        assert!(said[0].contains("control this computer") && marker.exists());
        let mut asked = false;
        ensure(
            Some(&marker),
            &mut || {
                asked = true;
                None
            },
            &mut |_| {},
        )
        .unwrap();
        assert!(!asked, "a remembered yes shows no screen");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn anything_but_yes_or_no_input_cancels_and_remembers_nothing() {
        let dir = scratch("no");
        let marker = dir.join(MARKER_FILE);
        for typed in [Some("y\n".to_string()), Some("\n".into()), Some("no".into()), None] {
            let t = typed.clone();
            assert!(
                ensure(Some(&marker), &mut || t.clone(), &mut |_| {}).is_err(),
                "{typed:?}"
            );
        }
        assert!(!marker.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_marker_place_it_asks_every_time() {
        assert!(ensure(None, &mut || Some("yes".into()), &mut |_| {}).is_ok());
        assert!(ensure(None, &mut || None, &mut |_| {}).is_err());
    }

    #[test]
    fn live_is_its_own_consent_per_company_and_says_what_it_costs() {
        let (google, openai) = (Consent::live("Google"), Consent::live("OpenAI"));
        let markers = [
            &google.marker,
            &openai.marker,
            &Consent::drive().marker,
            &Consent::hands_free().marker,
        ];
        let distinct: std::collections::HashSet<_> = markers.iter().collect();
        assert_eq!(distinct.len(), 4, "one yes never covers another");
        for want in [
            "streamed to Google",
            "costs money",
            "a second",
            "Saying yes does nothing",
            "Esc twice",
        ] {
            assert!(google.screen.contains(want), "{want}");
        }
        assert!(Consent::hands_free().screen.contains("No audio leaves it"));
        let dir = scratch("live");
        let marker = dir.join(&google.marker);
        let no = google.ensure(Some(&marker), &mut || Some("y".into()), &mut |_| {});
        assert!(no.unwrap_err().contains("Live mode with Google was not allowed"));
        assert!(!marker.exists());
    }
}
