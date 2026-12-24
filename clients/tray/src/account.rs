//! Which AI account plans for LookPa: a Claude plan, a ChatGPT plan, or the
//! user's own API key. The choices, texts and checks are here, so they test
//! without a window.

/// A plan that is used through its company's own program, which keeps the sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    Claude,
    ChatGpt,
}

impl Plan {
    pub fn name(self) -> &'static str {
        match self {
            Plan::Claude => "Claude",
            Plan::ChatGpt => "ChatGPT",
        }
    }
    /// The program that holds the sign-in, as the user knows it.
    pub fn program(self) -> &'static str {
        match self {
            Plan::Claude => "Claude Code",
            Plan::ChatGpt => "Codex",
        }
    }
    /// Its command, without an extension.
    pub fn command(self) -> &'static str {
        match self {
            Plan::Claude => "claude",
            Plan::ChatGpt => "codex",
        }
    }
    pub fn status_args(self) -> &'static [&'static str] {
        match self {
            Plan::Claude => &["auth", "status"],
            Plan::ChatGpt => &["login", "status"],
        }
    }
    pub fn login_args(self) -> &'static str {
        match self {
            Plan::Claude => "auth login",
            Plan::ChatGpt => "login",
        }
    }
    /// Where the company's own install instructions are.
    pub fn setup_url(self) -> &'static str {
        match self {
            Plan::Claude => "https://code.claude.com/docs/en/setup",
            Plan::ChatGpt => "https://developers.openai.com/codex",
        }
    }
    pub fn planner(self) -> &'static str {
        match self {
            Plan::Claude => crate::settings::DEFAULT_PLANNER,
            Plan::ChatGpt => "chatgpt",
        }
    }
}

/// A company whose API key LookPa can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vendor {
    OpenAi,
    Anthropic,
    Gemini,
    OpenRouter,
}

pub const VENDORS: [Vendor; 4] = [Vendor::OpenAi, Vendor::Anthropic, Vendor::Gemini, Vendor::OpenRouter];

impl Vendor {
    pub fn name(self) -> &'static str {
        match self {
            Vendor::OpenAi => "OpenAI",
            Vendor::Anthropic => "Anthropic",
            Vendor::Gemini => "Google Gemini",
            Vendor::OpenRouter => "OpenRouter",
        }
    }
    /// The variable the brain reads the key from (DEFAULT_KEY_ENVS in src/lookpa/config.py).
    pub fn env(self) -> &'static str {
        match self {
            Vendor::OpenAi => "OPENAI_API_KEY",
            Vendor::Anthropic => "ANTHROPIC_API_KEY",
            Vendor::Gemini => "GEMINI_API_KEY",
            Vendor::OpenRouter => "OPENROUTER_API_KEY",
        }
    }
    /// The model used with this key (DEFAULT_PROVIDERS and model_picks.json in src/lookpa).
    pub fn planner(self) -> &'static str {
        match self {
            Vendor::OpenAi => "openai:gpt-6-luna",
            Vendor::Anthropic => "anthropic:claude-haiku-5-5",
            Vendor::Gemini => "gemini:gemini-3.1-flash-lite",
            Vendor::OpenRouter => "openrouter:anthropic/claude-haiku-5.5",
        }
    }
    /// The company a key names itself for, by its public prefix.
    fn of_key(key: &str) -> Option<Vendor> {
        [
            ("sk-ant-", Vendor::Anthropic),
            ("sk-or-", Vendor::OpenRouter),
            ("sk-proj-", Vendor::OpenAi),
            ("AIza", Vendor::Gemini),
        ]
        .into_iter()
        .find_map(|(prefix, v)| key.starts_with(prefix).then_some(v))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Account {
    Plan(Plan),
    Key(Vendor),
    /// The brain's own config, the test planner, or a hand-edited choice.
    Other,
}

/// The account a planner spec uses.
pub fn of(planner: &str) -> Account {
    match planner.split(':').next().unwrap_or("") {
        "claude-cli" | "claude-code" => Account::Plan(Plan::Claude),
        "chatgpt" => Account::Plan(Plan::ChatGpt),
        "openai" => Account::Key(Vendor::OpenAi),
        "anthropic" => Account::Key(Vendor::Anthropic),
        "gemini" => Account::Key(Vendor::Gemini),
        "openrouter" => Account::Key(Vendor::OpenRouter),
        _ => Account::Other,
    }
}

/// The planner to switch to when the user signs in to `plan` from the menu:
/// signing in means wanting to use it. None: it is in use already, and a
/// chosen model (Haiku) stays.
pub fn switch_for_sign_in(planner: &str, plan: Plan) -> Option<&'static str> {
    (of(planner) != Account::Plan(plan)).then_some(plan.planner())
}

const KEY_MIN: usize = 20;
/// Longer than any key in use, and well inside what Windows stores (2560 bytes).
pub const KEY_MAX: usize = 512;

/// The key as pasted, without the spaces around it, or what is wrong with it.
/// The message never repeats the key.
pub fn check_key(vendor: Vendor, pasted: &str) -> Result<String, String> {
    let key = pasted.trim();
    if key.is_empty() {
        return Err("Paste the key first.".into());
    }
    if key.len() < KEY_MIN || key.len() > KEY_MAX || !key.chars().all(|c| c.is_ascii_graphic()) {
        return Err("That does not look like a whole API key. Copy it again and paste it.".into());
    }
    match Vendor::of_key(key) {
        Some(other) if other != vendor => Err(format!(
            "That looks like a key from {}, not {}.",
            other.name(),
            vendor.name()
        )),
        _ => Ok(key.into()),
    }
}

pub const ASK_ACCOUNT: &str = "LookPa needs an AI to work out what to do. Which one do you have?\n\n\
    You can change this later: click the LookPa icon, then AI account.";
pub const ACCOUNT_CHOICES: [&str; 4] = [
    "A Claude plan",
    "A ChatGPT plan",
    "My own API key (pay per use)",
    "Not now",
];
pub const ASK_VENDOR: &str = "Which company is your API key from?";

pub fn ask_key(vendor: Vendor, problem: Option<&str>) -> String {
    let name = vendor.name();
    let problem = problem.map(|p| format!("{p}\n\n")).unwrap_or_default();
    format!(
        "{problem}Paste your {name} API key.\n\n\
         {name} bills every request to this key. A Claude or ChatGPT plan does not cover it.\n\n\
         For each step, LookPa sends {name} your request and a picture of the screen.\n\n\
         The key is kept in Windows Credential Manager on this PC, for your Windows account."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{PLANNERS, valid_planner};

    #[test]
    fn every_choice_leads_to_its_own_account() {
        for v in VENDORS {
            assert_eq!(of(v.planner()), Account::Key(v));
            assert!(valid_planner(v.planner()));
        }
        for p in [Plan::Claude, Plan::ChatGpt] {
            assert_eq!(of(p.planner()), Account::Plan(p));
            assert!(
                PLANNERS.iter().any(|(_, spec)| *spec == p.planner()),
                "it is in the menu"
            );
        }
        assert_eq!(of("claude-code:haiku"), Account::Plan(Plan::Claude));
        assert_eq!(of(""), Account::Other);
        assert_eq!(of("fake"), Account::Other);
    }

    #[test]
    fn signing_in_switches_to_that_plan_and_keeps_a_chosen_model() {
        assert_eq!(
            switch_for_sign_in("chatgpt", Plan::Claude),
            Some(Plan::Claude.planner())
        );
        assert_eq!(switch_for_sign_in("openai:gpt-6-luna", Plan::ChatGpt), Some("chatgpt"));
        assert_eq!(switch_for_sign_in("claude-cli:haiku", Plan::Claude), None);
        assert_eq!(switch_for_sign_in("chatgpt", Plan::ChatGpt), None);
    }

    #[test]
    fn a_key_is_trimmed_and_checked_for_the_company() {
        let key = format!("sk-proj-{}", "a".repeat(30));
        assert_eq!(check_key(Vendor::OpenAi, &format!("  {key}\r\n")), Ok(key.clone()));
        let wrong = check_key(Vendor::Gemini, &key).unwrap_err();
        assert!(wrong.contains("OpenAI, not Google Gemini"), "{wrong}");
        assert!(
            check_key(Vendor::OpenAi, &format!("sk-{}", "b".repeat(30))).is_ok(),
            "an older key"
        );
        for bad in ["", "   ", "short", "two words that are long enough", &"x".repeat(600)] {
            assert!(check_key(Vendor::OpenAi, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_refused_key_is_never_repeated() {
        let secret = "sk-ant-verysecretverysecret";
        let why = check_key(Vendor::OpenAi, secret).unwrap_err();
        assert!(!why.contains("secret") && !ask_key(Vendor::OpenAi, Some(&why)).contains("secret"));
    }

    #[test]
    fn the_key_question_says_who_is_paid_what_is_sent_and_where_the_key_stays() {
        let text = ask_key(Vendor::OpenAi, None);
        for part in ["OpenAI bills", "picture of the screen", "Windows Credential Manager"] {
            assert!(text.contains(part), "{part}");
        }
    }
}
