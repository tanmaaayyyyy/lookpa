# LookPa on Windows

LookPa is a voice-driven computer-use agent: a Python brain (`lookpa serve`) plans, a Rust client (`lookpa-windows`) captures the screen, hears you and acts. The tray app starts both for you. Personal experiment, MIT licensed; the Windows client is new and mostly tested on one PC.

## Install

`clients/windows/packaging/build-msi.ps1` builds an installer, `LookPa-<version>-x64.msi`. No download is published yet. It is not signed, so Windows may warn before it runs, and it needs administrator approval. It brings its own Python and speech packages.

1. Open **LookPa** from the Start menu. A welcome window opens with a **Start LookPa** button, and a round icon appears next to the clock. To keep it visible, drag it from the `^` list onto the taskbar. If you cannot find it, open **LookPa** again: its menu opens on screen.
2. Click the icon. Under **Mode**, pick an app window, or **Guide**.
3. Choose **Start**. The first time, LookPa asks before it downloads its speech model (about 670 MB, from huggingface.co) and shows the progress. **Cancel** stops it and leaves nothing half done.
4. The first start asks which AI you have: a Claude plan, a ChatGPT plan or your own API key. If the plan's program (Claude Code or Codex) is missing or signed out, LookPa says so and offers the next step.

### Uninstall

Quit LookPa from its icon, then remove it in Windows Settings > Apps. That removes the program, its Python, the Start menu entry and the PATH entry. It keeps your own files, so that a reinstall or an update finds them again. To remove those too, delete these folders:

| Folder | Holds |
|---|---|
| `%LOCALAPPDATA%\LookPa` | Settings (`tray.json`), logs, the consents you gave |
| `%USERPROFILE%\.lookpa` | The speech model (`models`, about 670 MB) and the brain's own files |

## Start the tray from source

From `clients\` (build once):

```powershell
cargo build --release -p lookpa-tray -p lookpa-windows
$env:LOOKPA_PYTHON='C:\path\to\lookpa\.venv\Scripts\python.exe'
Start-Process .\target\release\lookpa-tray.exe
```

A grey icon appears. Menu: **Start/Stop**, **Mode**, **Listening**, **AI account**, **Hotkey**, **Open log**, **Quit**. Start/stop also on `Ctrl+Shift+F8` (F7 and F6 are offered too). Settings live in `%LOCALAPPDATA%\LookPa\tray.json`, logs in `%LOCALAPPDATA%\LookPa\logs`. Closing the tray ends the brain and client.

## Modes

| Mode | What it does |
|---|---|
| **Background** (default) | Works inside one app window you pick (e.g. Notepad), even behind other windows. Your mouse and keyboard stay yours. Only that window is captured. |
| **Drive** | Uses the real desktop with synthetic mouse and keys. First use shows a consent screen. Any real click, scroll or key press by you stops the run. Moving the mouse stops it between steps, but not in the middle of typing. |
| **Guide** | Draws where to click (boxes, arrows, steps) and clicks nothing. The drawings stay for 30 seconds, or until the next answer. |
| Dry run (CLI only) | Plans and prints, performs nothing. |

## On screen

- **Top bar**: a small dark bar that shows when the mic is on and what was heard. Hidden from screen recordings.
- **Buddy**: a companion that follows your cursor and shows a short bubble when something goes wrong. Hidden from recordings unless you tick **Show Buddy in recordings (for filming)** in the tray menu.

## Listening

- **Push to talk** (default): hold the talk key, speak, release. The task can start while you are still talking.
- **Hands-free**: an on-device detector finds each sentence; the mic turns off after 10 minutes of silence. `Ctrl+Shift+F9` mutes.
- **Live** (paid, Gemini or OpenAI key): continuous audio and about 1 screen frame per second go to that company. Opt-in with its own consent. **Only tested against a fake service**, never a real one.

## Keys

| Key | Does |
|---|---|
| Talk key (Right Ctrl in Drive, configurable) | Hold to talk. When LookPa asks a yes/no question, a physical press is **yes**. |
| `Esc` | **No** to a question. Pressed twice: stops everything. |
| Tray > **Stop** | Stops the session. There is no on-screen Stop button. |
| `Ctrl+Shift+F8` | Start/stop the tray session. |
| `Ctrl+Shift+F9` | Mute/unmute the mic (hands-free and Live). |

Silence is always **no**. Spoken "yes" never approves anything. Sends, deletes, payments, quit and close ask first. In Drive, LookPa checks the button or box it is about to use, so opening apps, clicking into fields and drafting text do not ask. If it cannot tell what the target is, it may still ask.

## Planners

Set under Tray > AI account. New settings default to `claude-cli:sonnet`; an existing `tray.json` keeps its choice.

- `claude-cli:sonnet` / `haiku`: your own Claude plan through the official `claude` program, no key. Uses your plan's usage limits. See [claude-plan.md](claude-plan.md).
- `chatgpt`: your ChatGPT plan (subject to its limits).
- **My OpenAI / Anthropic / Google Gemini / OpenRouter API key**: paste the key once. It is kept in Windows Credential Manager for your Windows account, never in `tray.json` or a log, and given only to the brain. The company bills every request to that key. **Remove my saved API keys** deletes them. In our small benchmark the Gemini model passed 8 of 12 safety checks; the OpenAI and Claude Haiku models passed all 12.
- Other companies: `lookpa serve --provider`.
- `fake`: tests only.

## What is sent where

- **Voice (push to talk, hands-free)**: transcribed on this PC (parakeet:v3). Audio does not leave it. Live mode is the exception.
- **Screen**: each planner turn sends a screenshot (Background: only the chosen window) and your task text to the planner's company: Anthropic for `claude-cli`, OpenAI for `chatgpt`, and so on. Your last few requests and how they ended go with the next one (kept in memory only, cleared on Stop or a mode change). Nothing is sent while idle.
- **Claude sign-in**: only the official `claude` program touches it. LookPa never reads it.
- **Local**: settings, logs, saved routines.

## Known limits

- Drive pastes text of 40 characters or more, because Windows 11 Notepad loses letters of long typed text. It borrows your clipboard for about a second and puts back copied text or pictures. If you copied files, or the window is a terminal or a remote desktop, it types instead and letters can go missing. Apps that block pasting may show nothing. Pasted text appears at once, so `Esc` cannot stop it halfway; `Ctrl+Z` usually undoes it.
- Background mode: click and drag in some apps report success but do nothing; select-all/typing work in plain text boxes.
- A planner can misread speech or choose a wrong target; the safety gate and confirmations still apply, but supervise Drive.
- Claude-plan use counts against your plan; long Drive tasks can use a lot. Personal use only; do not share a signed-in PC as a service.
- Measured on one single-monitor PC. Multi-monitor and mixed-DPI drawing are unit-tested only. Live mode and the tray menu dialogs were not exercised against the real thing.
- Programs running as administrator are not covered by the input hooks.

## Measured speed (dry run, synthetic 1280x800 screen)

6 tasks per model ("click the blue button", "click the text box and type hello", "click the text box"; 2 runs each), one planner request per turn, warm brain. Time from task start:

| Planner | First command | Per turn | Total task | Plan correct |
|---|---|---|---|---|
| `claude-cli:sonnet` | 1.4-2.0 s | 1.6-2.1 s | 1.6-2.2 s (1 turn) | 6 of 6 |
| `claude-cli:haiku` | 1.5-3.3 s | 1.5-3.4 s | 3.4-4.6 s (1-2 turns) | 6 of 6 |
| `chatgpt` default (earlier run, other tasks) | not recorded | median first token 5.7 s | 30 s for 3 tasks (about 10 s each) | not rated |

Sonnet was faster overall because it finishes in the same reply (`click` plus `done`) where Haiku used a second turn. Real tasks on real screens will take longer; this measures planner latency, not the whole job. Small sample, one machine.
