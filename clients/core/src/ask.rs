//! Asking the user in the console before a risky step (send, delete, pay...).
//!
//! One thread reads stdin for the whole run and hands lines over a channel,
//! so a question can time out without leaving a reader behind. Only an
//! explicit yes approves; no answer in time, end of input or anything else is
//! a no.

use std::io::BufRead;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// What a typed line means: Some(true) yes, Some(false) no, None not an answer.
pub fn answer(line: &str) -> Option<bool> {
    match line.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Some(true),
        "n" | "no" => Some(false),
        _ => None,
    }
}

/// The question shown to the user.
pub fn question(summary: &str, wait: Duration, how: &str) -> String {
    format!(
        "Freefall wants to: {summary}\n  Allow? {how} (no answer in {} s = no)",
        wait.as_secs()
    )
}

/// Answers from typed lines.
pub struct LineAsker {
    lines: Receiver<String>,
}

impl LineAsker {
    /// Lines from any source (tests feed them through a channel).
    pub fn new(lines: Receiver<String>) -> Self {
        LineAsker { lines }
    }

    /// Lines typed in this console.
    pub fn stdin() -> Self {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new()
            .name("freefall-stdin".into())
            .spawn(move || {
                for line in std::io::stdin().lock().lines() {
                    let Ok(l) = line else { break };
                    if tx.send(l).is_err() {
                        break;
                    }
                }
            });
        LineAsker::new(rx)
    }

    /// Ask once. Lines typed before the question are dropped: they answered
    /// nothing.
    pub fn ask(&mut self, summary: &str, wait: Duration, say: &mut dyn FnMut(String)) -> bool {
        while self.lines.try_recv().is_ok() {}
        say(question(summary, wait, "type y + Enter for yes, n for no"));
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => match answer(&line) {
                    Some(yes) => {
                        say(if yes { "  allowed" } else { "  refused" }.into());
                        return yes;
                    }
                    None => say("  please type y or n".into()),
                },
                Err(RecvTimeoutError::Timeout) => {
                    say("  no answer: refused".into());
                    return false;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    say("  no console input: refused".into());
                    return false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_yes_approves() {
        assert_eq!(answer(" Y "), Some(true));
        assert_eq!(answer("yes"), Some(true));
        assert_eq!(answer("N"), Some(false));
        assert_eq!(answer(""), None);
        assert_eq!(answer("sure"), None);
    }

    #[test]
    fn a_typed_yes_approves_and_a_no_refuses() {
        let (tx, rx) = channel();
        let mut asker = LineAsker::new(rx);
        let mut said = Vec::new();
        tx.send("maybe".into()).unwrap(); // typed before the question: dropped
        let t = tx.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            t.send("what".into()).unwrap();
            t.send("y".into()).unwrap();
        });
        assert!(asker.ask("press Return", Duration::from_secs(5), &mut |l| said.push(l)));
        h.join().unwrap();
        assert!(said[0].contains("press Return") && said[0].contains("y + Enter"));
        assert!(said.iter().any(|l| l.contains("please type y or n")));
        tx.send("n".into()).unwrap();
        // The "n" was typed before this question, so it is dropped; then time runs out.
        assert!(!asker.ask("delete", Duration::from_millis(50), &mut |_| {}));
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            tx.send("no".into()).unwrap();
        });
        assert!(!asker.ask("delete", Duration::from_secs(5), &mut |_| {}));
        h.join().unwrap();
    }

    #[test]
    fn no_answer_in_time_or_no_input_is_a_no() {
        let (tx, rx) = channel::<String>();
        let mut asker = LineAsker::new(rx);
        let mut said = Vec::new();
        assert!(!asker.ask("send", Duration::from_millis(20), &mut |l| said.push(l)));
        assert!(said.last().unwrap().contains("no answer"));
        drop(tx);
        assert!(!asker.ask("send", Duration::from_secs(5), &mut |l| said.push(l)));
        assert!(said.last().unwrap().contains("no console input"));
    }
}
