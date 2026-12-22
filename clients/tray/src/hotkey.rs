//! Parsing the global start/stop hotkey ("ctrl+shift+f8").
//!
//! Refused on purpose: a key with no modifier, Esc (Esc twice stops a run), Right Alt and
//! Right Ctrl (the voice talk key and the Drive "yes" key), and Ctrl+Alt (that
//! is how Windows types AltGr characters on many keyboard layouts).

pub const MOD_ALT: u32 = 0x1;
pub const MOD_CONTROL: u32 = 0x2;
pub const MOD_SHIFT: u32 = 0x4;
pub const MOD_WIN: u32 = 0x8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    /// `MOD_*` bits, as `RegisterHotKey` wants them.
    pub mods: u32,
    /// Windows virtual-key code.
    pub vk: u32,
}

fn key_code(name: &str) -> Option<u32> {
    let bytes = name.as_bytes();
    match bytes {
        [c @ b'a'..=b'z'] => Some(u32::from(c.to_ascii_uppercase())),
        [c @ b'0'..=b'9'] => Some(u32::from(*c)),
        [b'f', rest @ ..] if !rest.is_empty() => {
            let n: u32 = name[1..].parse().ok()?;
            (1..=24).contains(&n).then(|| 0x70 + n - 1)
        }
        _ => match name {
            "space" => Some(0x20),
            "enter" | "return" => Some(0x0D),
            "tab" => Some(0x09),
            "insert" => Some(0x2D),
            "delete" => Some(0x2E),
            "home" => Some(0x24),
            "end" => Some(0x23),
            "pageup" => Some(0x21),
            "pagedown" => Some(0x22),
            _ => None,
        },
    }
}

/// Parse `ctrl+shift+f8`. Words are case-insensitive and joined with `+`.
pub fn parse(text: &str) -> Result<Hotkey, String> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Err("the hotkey is empty".into());
    }
    let (mut mods, mut vk) = (0u32, None);
    for part in lower.split('+').map(str::trim) {
        let bit = match part {
            "ctrl" | "control" => MOD_CONTROL,
            "alt" => MOD_ALT,
            "shift" => MOD_SHIFT,
            "win" | "windows" => MOD_WIN,
            "ralt" | "rctrl" | "rightalt" | "rightctrl" => {
                return Err(format!(
                    "{part} is the talk key or the Drive yes key; pick another hotkey"
                ));
            }
            "esc" | "escape" => return Err("Esc twice stops a run; pick another hotkey".into()),
            other => {
                if vk
                    .replace(key_code(other).ok_or(format!("unknown key '{other}'"))?)
                    .is_some()
                {
                    return Err("a hotkey has one key plus modifiers".into());
                }
                continue;
            }
        };
        mods |= bit;
    }
    let vk = vk.ok_or("a hotkey needs a key, not only modifiers")?;
    if mods == 0 {
        return Err("a hotkey needs a modifier (ctrl, shift, alt or win)".into());
    }
    if mods & (MOD_CONTROL | MOD_ALT) == (MOD_CONTROL | MOD_ALT) {
        return Err("Ctrl+Alt is AltGr on many keyboards; use Ctrl+Shift instead".into());
    }
    Ok(Hotkey { mods, vk })
}

/// A readable form for menus and messages: `Ctrl+Shift+F8`.
pub fn describe(text: &str) -> String {
    text.split('+')
        .map(|p| {
            let p = p.trim().to_ascii_lowercase();
            let mut c = p.chars();
            c.next()
                .map_or(String::new(), |f| f.to_ascii_uppercase().to_string() + c.as_str())
        })
        .collect::<Vec<_>>()
        .join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_parses_to_ctrl_shift_f8() {
        assert_eq!(
            parse("Ctrl+Shift+F8").unwrap(),
            Hotkey {
                mods: MOD_CONTROL | MOD_SHIFT,
                vk: 0x77
            }
        );
    }

    #[test]
    fn letters_digits_and_names_work() {
        assert_eq!(parse("win+shift+k").unwrap().vk, u32::from(b'K'));
        assert_eq!(parse("ctrl+shift+7").unwrap().vk, u32::from(b'7'));
        assert_eq!(parse("alt+space").unwrap().vk, 0x20);
        assert_eq!(parse(" shift + f12 ").unwrap().vk, 0x7B);
    }

    #[test]
    fn keys_that_clash_with_freefall_are_refused() {
        for bad in [
            "esc",
            "ctrl+esc",
            "ralt+f8",
            "ctrl+rctrl+f8",
            "ctrl+alt+f8",
            "ctrl+alt+shift+k",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn malformed_hotkeys_are_refused() {
        for bad in [
            "",
            "f8",
            "ctrl",
            "ctrl+shift",
            "ctrl+f25",
            "ctrl+f0",
            "ctrl+a+b",
            "ctrl+banana",
            "ctrl++f8",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_hotkey_reads_well_in_a_menu() {
        assert_eq!(describe("ctrl+shift+f8"), "Ctrl+Shift+F8");
    }
}
