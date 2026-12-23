//! Consent before the first frame of a real run, as the Mac app's disclosure
//! screen (`Disclosure.Consent`): the user sees who receives the screen, text
//! and audio, and says yes before anything is captured. The answer is kept
//! per set of recipients in `~/.lookpa/client-consent.json`: a run whose
//! recipients were all accepted before goes ahead, a new one (another model,
//! a hosted safety check) asks again. Everything staying on this computer
//! still needs the first yes.
//!
//! `--fake` runs send the fixture frame, never this computer's screen, and do
//! not ask.
//!
//! Second kind, [`Consent`]: one screen and one remembered yes each for Drive
//! mode, hands-free listening and Live. Those are asked in addition to the
//! recipients above; neither yes covers the other.

use std::collections::BTreeSet;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The file the accepted recipients live in, under `~/.lookpa`.
pub const FILE: &str = "client-consent.json";

/// Shows the question and reads the answer; None when no one can answer.
pub type Ask = Box<dyn FnMut(&str) -> Option<String>>;

/// Names the recipients and asks for a yes, once per recipient set.
pub struct Gate {
    /// Where the accepted set is kept. None: nothing is remembered (no home).
    path: Option<PathBuf>,
    /// `--yes`: the user accepted on the command line.
    yes: bool,
    /// Shows the question and reads the answer. None: no one can answer
    /// (no terminal, end of input).
    ask: Ask,
    /// What is shared and how to stop, printed once the user said yes.
    sharing: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct Stored {
    accepted: BTreeSet<String>,
}

impl Gate {
    pub fn new(path: Option<PathBuf>, yes: bool, ask: Ask) -> Self {
        Gate {
            path,
            yes,
            ask,
            sharing: None,
        }
    }

    /// Print `line` (what is shared, how to stop) after the yes, not before
    /// the question.
    pub fn sharing(mut self, line: String) -> Self {
        self.sharing = Some(line);
        self
    }

    /// The gate of a real run in a terminal: `~/.lookpa/client-consent.json`,
    /// the question on stderr and the answer from stdin.
    pub fn terminal(yes: bool) -> Self {
        Gate::new(default_path(), yes, Box::new(ask_terminal))
    }

    /// The recipients accepted so far; None before the first yes.
    fn accepted(&self) -> Option<BTreeSet<String>> {
        let text = std::fs::read_to_string(self.path.as_ref()?).ok()?;
        serde_json::from_str::<Stored>(&text).ok().map(|s| s.accepted)
    }

    fn remember(&self, accepted: BTreeSet<String>) -> Result<(), String> {
        let Some(path) = &self.path else { return Ok(()) };
        if let Some(dir) = path.parent() {
            create_private_dir(dir).map_err(|e| format!("cannot keep the consent in {}: {e}", dir.display()))?;
        }
        let text = serde_json::to_string_pretty(&Stored { accepted }).expect("a set of strings serializes");
        std::fs::write(path, text).map_err(|e| format!("cannot keep the consent in {}: {e}", path.display()))
    }

    /// Ok once the user accepted every name in `recipients` (now or on an
    /// earlier run); an error, and no frame, otherwise. `output` gets the
    /// line that says which way it went.
    pub fn check(&mut self, recipients: &[String], output: &mut dyn FnMut(String)) -> Result<(), String> {
        let before = self.accepted();
        let new: Vec<&String> = recipients
            .iter()
            .filter(|r| !before.as_ref().is_some_and(|a| a.contains(*r)))
            .collect();
        if before.is_some() && new.is_empty() {
            output("consent: accepted on an earlier run for these recipients".into());
            output_sharing(&self.sharing, output);
            return Ok(());
        }
        let whom = if recipients.is_empty() {
            "the brain on this computer; it names no hosted service".to_string()
        } else {
            recipients.join(", ")
        };
        if self.yes {
            output(format!("consent: accepted with --yes for {whom}"));
        } else {
            let changed = if before.is_some() {
                let names: Vec<&str> = new.iter().map(|s| s.as_str()).collect();
                format!(
                    " The recipients changed since you last accepted: {} is new.",
                    names.join(", ")
                )
            } else {
                String::new()
            };
            let question = format!(
                "LookPa sends your screen, the text you type and the text of the app you use to {whom}, \
                 while this run lasts.{changed} No screen is sent before you accept. \
                 Press Enter to accept, or type n and Enter to stop: "
            );
            let answer = (self.ask)(&question);
            let yes = answer.as_deref().is_some_and(|a| {
                let a = a.trim().to_ascii_lowercase();
                a.is_empty() || a == "y" || a == "yes"
            });
            if !yes {
                return Err(match answer {
                    None => "no screen sent: LookPa needs your yes before the first frame, and no one could \
                             answer (no terminal). Run it in a terminal, or add --yes to accept the recipients \
                             it names."
                        .into(),
                    Some(_) => "no screen sent: you did not accept".into(),
                });
            }
            output(format!("consent: accepted for {whom}"));
        }
        let mut accepted = before.unwrap_or_default();
        accepted.extend(recipients.iter().cloned());
        self.remember(accepted)?;
        output_sharing(&self.sharing, output);
        Ok(())
    }
}

fn output_sharing(sharing: &Option<String>, output: &mut dyn FnMut(String)) {
    if let Some(line) = sharing {
        output(line.clone());
    }
}

/// `~/.lookpa/client-consent.json`: the user's home, USERPROFILE first on
/// Windows (a HOME set by Git Bash or MSYS may point elsewhere), HOME first
/// everywhere else.
pub fn default_path() -> Option<PathBuf> {
    let order = if cfg!(windows) {
        ["USERPROFILE", "HOME"]
    } else {
        ["HOME", "USERPROFILE"]
    };
    let home = order
        .iter()
        .find_map(|name| std::env::var_os(name).filter(|h| !h.is_empty()))?;
    Some(Path::new(&home).join(".lookpa").join(FILE))
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// The question on stderr, the answer from stdin; None when stdin is not a
/// terminal (a menu entry, a pipe) or at end of input.
pub fn ask_terminal(question: &str) -> Option<String> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return None;
    }
    eprint!("{question}");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    match stdin.lock().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line),
    }
}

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
    // The Windows client has no on-screen Stop button.
    let stop = if cfg!(windows) {
        "Esc twice"
    } else {
        "Esc twice or the Stop button"
    };
    format!(
        "\
Live mode: your voice and your screen are streamed to {company}, and it costs money.
  - While the badge says LIVE, the microphone and about one picture of your screen a second
    (or of the one app you picked) go to {company}, including anything private on it.
  - {company} bills your API key for it, by use. Longer sessions cost more per minute.
  - On a free API plan the company may use what it receives to improve its products.
  - It stops by itself after a quiet time and at a maximum length. The badge shows the time.
  - Ctrl+Shift+F9 turns the microphone off and on. {stop} ends it.
  - Before it sends, deletes or pays, it asks for a key press. Saying yes does nothing."
    )
}

fn home() -> Option<PathBuf> {
    std::env::var_os("LOOKPA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("LookPa")))
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".lookpa")))
}

/// What the user is agreeing to.
pub const SCREEN: &str = "\
Drive mode: LookPa will control this computer.
  - It moves the real mouse and presses real keys in whatever window is in front.
  - Click, scroll or press any key and it stops at once and lets go of every key it holds.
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
    use std::cell::RefCell;
    use std::rc::Rc;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lookpa-consent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// A gate that answers `answers` in order and records each question.
    fn gate(path: &Path, yes: bool, answers: &[Option<&str>]) -> (Gate, Rc<RefCell<Vec<String>>>) {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let log = asked.clone();
        let mut answers: Vec<Option<String>> = answers.iter().map(|a| a.map(String::from)).collect();
        answers.reverse();
        let ask = Box::new(move |q: &str| {
            log.borrow_mut().push(q.to_string());
            answers.pop().flatten()
        });
        (Gate::new(Some(path.to_path_buf()), yes, ask), asked)
    }

    #[test]
    fn enter_accepts_once_per_recipient_set_and_a_new_company_asks_again() {
        let d = dir("sets");
        let path = d.join(".lookpa").join(FILE);
        let mut out = Vec::new();
        let (mut g, asked) = gate(&path, false, &[Some("\n"), Some("")]);
        g.check(&names(&["Anthropic"]), &mut |l| out.push(l)).unwrap();
        assert_eq!(asked.borrow().len(), 1);
        assert!(asked.borrow()[0].contains("to Anthropic"), "{:?}", asked.borrow());
        // The same set on a later run: no question.
        g.check(&names(&["Anthropic"]), &mut |l| out.push(l)).unwrap();
        assert_eq!(asked.borrow().len(), 1);
        // A hosted safety check adds OpenAI: ask again, naming what is new.
        g.check(&names(&["Anthropic", "OpenAI"]), &mut |l| out.push(l)).unwrap();
        assert_eq!(asked.borrow().len(), 2);
        assert!(asked.borrow()[1].contains("OpenAI is new"), "{:?}", asked.borrow());
        // A subset of what was accepted is covered.
        g.check(&names(&["OpenAI"]), &mut |l| out.push(l)).unwrap();
        assert_eq!(asked.borrow().len(), 2);
        assert!(out[0].starts_with("consent: accepted for Anthropic"), "{out:?}");
        assert!(out[1].contains("earlier run"), "{out:?}");
        let stored = std::fs::read_to_string(&path).unwrap();
        assert!(stored.contains("Anthropic") && stored.contains("OpenAI"), "{stored}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "~/.lookpa stays private");
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn no_answer_or_a_no_sends_nothing_and_remembers_nothing() {
        let d = dir("refuse");
        let path = d.join(FILE);
        let (mut g, _) = gate(&path, false, &[None, Some("n\n")]);
        let err = g.check(&names(&["OpenAI"]), &mut |_| {}).unwrap_err();
        assert!(err.starts_with("no screen sent") && err.contains("--yes"), "{err}");
        let err = g.check(&names(&["OpenAI"]), &mut |_| {}).unwrap_err();
        assert_eq!(err, "no screen sent: you did not accept");
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn everything_local_still_needs_the_first_yes() {
        let d = dir("local");
        let path = d.join(FILE);
        let (mut g, asked) = gate(&path, false, &[None]);
        assert!(g.check(&[], &mut |_| {}).is_err());
        assert!(asked.borrow()[0].contains("names no hosted service"));
        let (mut g, _) = gate(&path, false, &[Some("y\n")]);
        g.check(&[], &mut |_| {}).unwrap();
        let (mut g, asked) = gate(&path, false, &[]);
        g.check(&[], &mut |_| {}).unwrap();
        assert!(asked.borrow().is_empty(), "accepted once");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn yes_on_the_command_line_accepts_without_asking_and_is_kept() {
        let d = dir("yes");
        let path = d.join(FILE);
        let (mut g, asked) = gate(&path, true, &[]);
        let mut out = Vec::new();
        g.check(&names(&["Google"]), &mut |l| out.push(l)).unwrap();
        assert!(asked.borrow().is_empty());
        assert_eq!(out, ["consent: accepted with --yes for Google"]);
        let (mut g, asked) = gate(&path, false, &[]);
        g.check(&names(&["Google"]), &mut |_| {}).unwrap();
        assert!(asked.borrow().is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_corrupt_consent_file_asks_again_and_is_replaced() {
        let d = dir("corrupt");
        let path = d.join(FILE);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(&path, b"{not json").unwrap();
        let (mut g, asked) = gate(&path, false, &[None]);
        assert!(g.check(&names(&["OpenAI"]), &mut |_| {}).is_err());
        assert_eq!(asked.borrow().len(), 1, "an unreadable file is no yes");
        let (mut g, _) = gate(&path, false, &[Some("")]);
        g.check(&names(&["OpenAI"]), &mut |_| {}).unwrap();
        let (mut g, asked) = gate(&path, false, &[]);
        g.check(&names(&["OpenAI"]), &mut |_| {}).unwrap();
        assert!(asked.borrow().is_empty(), "the new yes replaced it");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_sharing_line_comes_after_the_yes_only() {
        let d = dir("sharing");
        let path = d.join(FILE);
        let mut out = Vec::new();
        let (g, asked) = gate(&path, false, &[None, Some("")]);
        let mut g = g.sharing("LookPa is sharing your full screen".into());
        assert!(g.check(&names(&["OpenAI"]), &mut |l| out.push(l)).is_err());
        assert!(out.is_empty(), "{out:?}");
        assert!(asked.borrow()[0].contains("No screen is sent before you accept"));
        g.check(&names(&["OpenAI"]), &mut |l| out.push(l)).unwrap();
        assert_eq!(
            out,
            ["consent: accepted for OpenAI", "LookPa is sharing your full screen"]
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod first_run_tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lookpa-first-run-{name}-{}", std::process::id()));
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
