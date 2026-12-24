<div align="center">

# LookPa

### Look Pa, no hands.

**Hold a key, say what you want, watch your Windows PC do it.**

`Windows 11` · `Speech recognised on your PC` · `Your own Claude or ChatGPT plan` · `MIT`

<!-- demo GIF goes here: docs/media/demo.gif -->

</div>

> **Early personal project.** Built and tried on one Windows 11 PC. There is no download yet: you
> build it from source. It can control your mouse and keyboard, so watch it while it works.

## What it does

- 🎙️ **Talk to it.** Push to talk or hands-free. Speech becomes text on your PC.
- 🪟 **Works in the background.** It uses one window you pick while you keep your mouse.
- 🖱️ **Or takes the wheel.** Drive mode uses the real desktop. Click or press a key and it stops.
- 👉 **Or just shows you.** Guide mode draws where to click and clicks nothing.
- 🔁 **Follow-ups.** It remembers your last few requests until you stop it.
- 💜 **Buddy.** A small companion that follows your cursor and tells you when something is wrong.
- ✋ **Asks before it matters.** Sending, deleting, quitting and closing need a real key press.
  Saying "yes" approves nothing. `Esc` twice stops everything.

<!-- screenshots go here: docs/media/guide.png and docs/media/buddy.png -->

## Quick start

You need: Windows 11, [Python](https://www.python.org/) 3.12 or 3.13,
[uv](https://docs.astral.sh/uv/), [Rust](https://rustup.rs/) with the Visual Studio C++ Build
Tools, and a planner (easiest: [Claude Code](https://code.claude.com/docs/en/setup) signed in to
your own Claude plan).

```powershell
git clone https://github.com/tanmaaayyyyy/lookpa; cd lookpa
```

```powershell
uv venv --python 3.12; uv pip install -e ".[local-stt]"
```

```powershell
.\.venv\Scripts\lookpa.exe speech-model install parakeet:v3
```

```powershell
cargo build --release --manifest-path clients/Cargo.toml -p lookpa-tray -p lookpa-windows
```

```powershell
$env:LOOKPA_PYTHON="$PWD\.venv\Scripts\python.exe"; .\clients\target\release\lookpa-tray.exe
```

Then: press `Ctrl+Shift+F8` to start, hold **Right Ctrl**, say *"open Notepad and type hello"*,
let go. Something missing? Run `.\.venv\Scripts\lookpa.exe doctor`.

**Prefer an installer?** The repo can build one: an `.msi` with its own Python and speech packages,
so the PC it runs on needs neither Python nor Rust. No ready-made download exists yet, and it is
not signed. See [docs/windows.md](docs/windows.md#install).

## Keys

| Key | Does |
|---|---|
| `Ctrl+Shift+F8` | Start or stop |
| Right `Ctrl` (hold) | Talk. A press also means **yes** when LookPa asks |
| `Esc` | **No**. Twice: stop everything |
| `Ctrl+Shift+F9` | Mute or unmute in hands-free |

## Your privacy, plainly

- **Voice** (push to talk, hands-free) is turned into text on your PC.
- **Screenshots and your request** go to the company behind the planner you choose (Anthropic,
  OpenAI and so on). In Background mode, only the chosen window.
- **No telemetry.** Settings and logs stay on your PC.
- Optional **Live** mode streams audio and screen to Google or OpenAI. It has only been tested
  against a fake service.

Do not use it with screens you would not share with that company.

## Limits

- One PC, one monitor. Multi-monitor is only unit-tested.
- Some apps ignore background clicks and drags.
- It can mishear you or click the wrong thing.
- Claude plan use counts against your plan's limits; long tasks use a lot.
- Programs running as administrator are not covered by the stop keys.
- **Mac and Linux: untested.** That code is inherited from Freefall. It has not been built or run
  as LookPa on a Mac or a Linux PC.

## How it works

A Python **brain** plans, a Rust **client** hears you, captures the screen and acts, and a
**tray app** runs both. Details: [docs/windows.md](docs/windows.md) ·
[Claude plan setup](docs/claude-plan.md)

## Credits

LookPa is built on [**Freefall**](https://github.com/walidboulanouar/freefall) by Walid Boulanouar
and contributors (MIT), which supplies the brain, the safety gate and the client protocol. LookPa
adds the Windows voice experience. It is a separate project, not endorsed by Freefall.

Speech to text: [NVIDIA Parakeet TDT 0.6B v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3)
([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)), downloaded separately.

Freefall publishes its own [benchmarks](https://github.com/walidboulanouar/freefall/blob/main/BENCHMARKS.md).
They describe Freefall, not LookPa.

Not affiliated with Anthropic, OpenAI, Google or Microsoft.

## License

[MIT](LICENSE) © 2026 Freefall contributors and Tanmay Jain.

---

If LookPa made you smile, a ⭐ helps other people find it.
