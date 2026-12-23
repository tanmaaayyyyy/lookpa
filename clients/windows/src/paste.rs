//! What Drive mode pastes instead of typing (pure; `win::paste` does it).
//! Windows 11 Notepad drops and swaps letters of long typed text however the
//! keys are sent, so longer text goes through the clipboard, which is put
//! back afterwards.

/// Shorter text is typed.
pub const PASTE_MIN_CHARS: usize = 40;

/// Text to paste, then this many Return presses.
#[derive(Debug, PartialEq, Eq)]
pub struct Paste {
    pub body: String,
    pub returns: usize,
}

/// How to paste `text`; None when it must be typed: short, or with a Tab or
/// another control character, which act as keys. Line breaks at the end stay
/// Return presses (they may send a message or submit a form).
pub fn plan(text: &str) -> Option<Paste> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let body = text.trim_end_matches('\n');
    if body.chars().count() < PASTE_MIN_CHARS || body.chars().any(|c| c.is_control() && c != '\n') {
        return None;
    }
    Some(Paste {
        body: body.replace('\n', "\r\n"),
        returns: text.len() - body.len(),
    })
}

/// Windows that get typed text only: in a terminal Ctrl+V can mean something
/// else or run lines at once, and a remote desktop has its own clipboard.
pub fn window_takes_paste(class: &str) -> bool {
    const TYPED_ONLY: [&str; 9] = [
        "ConsoleWindowClass",
        "CASCADIA_HOSTING_WINDOW_CLASS",
        "PseudoConsoleWindow",
        "VirtualConsoleClass",
        "mintty",
        "PuTTY",
        "org.wezfurlong.wezterm",
        "Window Class", // Alacritty
        "TscShellContainerClass",
    ];
    !class.is_empty() && !TYPED_ONLY.iter().any(|c| c.eq_ignore_ascii_case(class))
}

/// What to do with one clipboard format before LookPa borrows the clipboard.
#[derive(Debug, PartialEq, Eq)]
pub enum Keep {
    /// Copy its bytes and put them back.
    Bytes,
    /// Windows makes it again from what is kept, or only its owner could use it.
    Skip,
    /// Files or something unknown: leave the clipboard alone.
    Refuse,
}

/// `name` is the registered name; empty for Windows' own formats.
pub fn keep(format: u32, name: &str) -> Keep {
    const CF_TEXT: u32 = 1;
    const CF_BITMAP: u32 = 2;
    const CF_OEMTEXT: u32 = 7;
    const CF_DIB: u32 = 8;
    const CF_PALETTE: u32 = 9;
    const CF_UNICODETEXT: u32 = 13;
    const CF_LOCALE: u32 = 16;
    const CF_DIBV5: u32 = 17;
    match (format, name) {
        // Windows offers every picture as CF_DIB and CF_DIBV5 too.
        (CF_UNICODETEXT | CF_LOCALE | CF_DIB | CF_DIBV5, _) => Keep::Bytes,
        (CF_TEXT | CF_OEMTEXT | CF_BITMAP | CF_PALETTE, _) | (_, "DataObject" | "Ole Private Data") => Keep::Skip,
        (
            _,
            "HTML Format"
            | "PNG"
            | "Rich Text Format"
            | "Rich Text Format Without Objects"
            | "RTF As Text"
            | "ExcludeClipboardContentFromMonitorProcessing"
            | "CanIncludeInClipboardHistory"
            | "CanUploadToCloudClipboard"
            | "Clipboard Viewer Ignore",
        ) => Keep::Bytes,
        (_, n) if n.starts_with("Chromium ") => Keep::Bytes,
        _ => Keep::Refuse,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_pasted_and_its_last_line_breaks_stay_keys() {
        let line = "a".repeat(PASTE_MIN_CHARS);
        assert_eq!(plan(&line[1..]), None, "short text is typed");
        assert_eq!(
            plan(&format!("{line}\nb\r\nc\n\n")),
            Some(Paste {
                body: format!("{line}\r\nb\r\nc"),
                returns: 2
            })
        );
        assert_eq!(plan(&format!("{line}\tb")), None, "Tab moves between fields");
        assert_eq!(plan(&"\n".repeat(60)), None);
    }

    #[test]
    fn terminals_and_unknown_windows_are_typed_into() {
        assert!(window_takes_paste("Notepad") && window_takes_paste("Chrome_WidgetWin_1"));
        assert!(!window_takes_paste("CASCADIA_HOSTING_WINDOW_CLASS"));
        assert!(!window_takes_paste("consolewindowclass") && !window_takes_paste(""));
    }

    #[test]
    fn text_and_pictures_can_be_put_back_but_not_files() {
        assert_eq!(keep(13, ""), Keep::Bytes);
        assert_eq!(keep(0xC001, "HTML Format"), Keep::Bytes);
        assert_eq!(keep(1, ""), Keep::Skip);
        assert_eq!(
            (keep(2, ""), keep(8, ""), keep(17, "")),
            (Keep::Skip, Keep::Bytes, Keep::Bytes)
        );
        for (format, name) in [(3, ""), (15, ""), (0xC003, "Embed Source")] {
            assert_eq!(keep(format, name), Keep::Refuse, "{format} {name}");
        }
    }
}
