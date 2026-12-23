# LookPa on Windows

LookPa is a voice-driven computer-use agent: a Python brain (`lookpa serve`) plans, a Rust client (`lookpa-windows`) captures the screen, hears you and acts. The tray app starts both for you. Personal experiment, MIT licensed; the Windows client is new and mostly tested on one PC.

## Start the tray

From `clients\` (build once; use your own target dir if you like):

```powershell
$env:CARGO_TARGET_DIR='E:\ft\target'; cargo build -p lookpa-tray -p lookpa-windows
$env:LOOKPA_PYTHON='C:\path\to\lookpa\.venv\Scripts\python.exe'
Start-Process E:\ft\target\debug\lookpa-tray.exe
```

A grey icon appears. Menu: **Start/Stop**, **Mode**, **Listening**, **Planner**, **Hotkey**, **Sign in with Claude**, **Open log**, **Quit**. Start/stop also on `Ctrl+Shift+F8` (F7 and F6 are offered too). Settings live in `%LOCALAPPDATA%\LookPa\tray.json`, logs in `%LOCALAPPDATA%\LookPa\logs`. Closing the tray ends the brain and client.

## Modes

| Mode | What it does |
|---|---|
| **Background** (default) | Works inside one app window you pick (e.g. Notepad), even behind other windows. Your mouse and keyboard stay yours. Only that window is captured. |
| **Drive** | Uses the real desktop with synthetic mouse and keys. First use shows a consent screen. Any real key or mouse movement by you stops the run (takeover). |
| **Guide** | Draws where to click (boxes, arrows, steps) and clicks nothing. |
| Dry run (CLI only) | Plans and prints, performs nothing. |

## Listening

- **Push to talk** (default): hold the talk key, speak, release. The task can start while you are still talking.
- **Hands-free**: an on-device detector finds each sentence; the mic turns off after 10 minutes of silence. `Ctrl+Shift+F9` mutes.
- **Live** (paid, Gemini or OpenAI key): continuous audio and about 1 screen frame per second go to that company. Opt-in with its own consent. **Only tested against a fake service**, never a real one.

## Keys

| Key | Does |
|---|---|
| Talk key (Right Ctrl in Drive, configurable) | Hold to talk. When LookPa asks a yes/no question, a physical press is **yes**. |
| `Esc` | **No** to a question. Pressed twice: stops everything. |
| On-screen red **Stop** button | Stops the task. During a question it counts as **no** and stops. Only a real mouse click counts. |
| `Ctrl+Shift+F8` | Start/stop the tray session. |
| `Ctrl+Shift+F9` | Mute/unmute the mic (hands-free and Live). |

Silence is always **no**. Spoken "yes" never approves anything. Sends, deletes, quit and close ask first.

## Planners

Set under Tray > Planner. New settings default to `claude-cli:sonnet`; an existing `tray.json` keeps its choice.

- `claude-cli:sonnet` / `haiku`: your own Claude plan through the official `claude` program, no key. Uses your plan's usage limits. See [claude-plan.md](claude-plan.md).
- `chatgpt`: your ChatGPT plan (subject to its limits).
- Gemini, OpenAI, OpenRouter and others with your own API key via `lookpa serve --provider`.
- `fake`: tests only.

## What is sent where

- **Voice (push to talk, hands-free)**: transcribed on this PC (parakeet:v3). Audio does not leave it. Live mode is the exception.
- **Screen**: each planner turn sends a screenshot (Background: only the chosen window) and your task text to the planner's company: Anthropic for `claude-cli`, OpenAI for `chatgpt`, and so on. Your last few requests and how they ended go with the next one (kept in memory only, cleared on Stop or a mode change). Nothing is sent while idle.
- **Claude sign-in**: only the official `claude` program touches it. LookPa never reads it.
- **Local**: settings, logs, saved routines.

## Known limits

- Background mode: click and drag in some apps report success but do nothing; select-all/typing work in plain text boxes.
- A planner can misread speech or choose a wrong target; the safety gate and confirmations still apply, but supervise Drive.
- Claude-plan use counts against your plan; long Drive tasks can use a lot. Personal use only; do not share a signed-in PC as a service.
- Measured on one single-monitor PC. Multi-monitor and mixed-DPI drawing are unit-tested only. Live mode, the tray menu dialogs and a physical click on Stop while a question is open were not exercised against the real thing.
- Programs running as administrator are not covered by the input hooks.

## Measured speed (dry run, synthetic 1280x800 screen)

6 tasks per model ("click the blue button", "click the text box and type hello", "click the text box"; 2 runs each), one planner request per turn, warm brain. Time from task start:

| Planner | First command | Per turn | Total task | Plan correct |
|---|---|---|---|---|
| `claude-cli:sonnet` | 1.4-2.0 s | 1.6-2.1 s | 1.6-2.2 s (1 turn) | 6 of 6 |
| `claude-cli:haiku` | 1.5-3.3 s | 1.5-3.4 s | 3.4-4.6 s (1-2 turns) | 6 of 6 |
| `chatgpt` default (earlier run, other tasks) | not recorded | median first token 5.7 s | 30 s for 3 tasks (about 10 s each) | not rated |

Sonnet was faster overall because it finishes in the same reply (`click` plus `done`) where Haiku used a second turn. Real tasks on real screens will take longer; this measures planner latency, not the whole job. Small sample, one machine.

## Compared with OpenAI Skydive

Only what was measured here is claimed for LookPa. Skydive's figures are OpenAI's claims and were not measured by us.

| | LookPa on Windows | Skydive |
|---|---|---|
| Planner latency | about 1.6-2.2 s per simple task with a Claude plan (above) | OpenAI claims a large speed-up from a purpose-built model; we did not test it |
| Works in the background | Yes, one window (Background mode) | per OpenAI |
| On-screen guidance | Yes, drawn boxes and arrows (Guide), tested on one monitor | per OpenAI |
| Voice | Push to talk and hands-free on-device; Live untested | per OpenAI |
| Open source / own planner | Yes (MIT); your Claude, ChatGPT or key | No |
| Maturity | Personal experiment, one tester | Product from OpenAI |

We cannot match a purpose-built model's speed.
