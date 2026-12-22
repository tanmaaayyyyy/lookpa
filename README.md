# LookPa

**Look Pa, no hands.** A voice-first computer-use agent for Windows: hold a key, say what you
want, and watch it work on your screen.

LookPa is based on the open-source project
[Freefall](https://github.com/walidboulanouar/freefall) by the Freefall contributors (MIT). Freefall
supplies the brain, the safety gate and the client protocol. LookPa adds a Windows voice
experience on top of its 0.3.0 release. It is a separate, personal project, not affiliated with
or endorsed by Freefall.

## What the Windows version adds

- **Push to talk and hands-free.** Speech is turned into text on your PC.
- **On-screen help.** A status badge, drawings that show where to click (Guide mode) and a red
  Stop button.
- **Tray app.** Start and stop, choose the mode, listening style and planner.
- **Your own Claude or ChatGPT plan** as the planner, or an API key.
- **Asks first.** Before the first screen leaves your PC it names who receives it. Sending,
  deleting, quitting and closing ask for a physical key press. Saying "yes" approves nothing.
  `Esc` twice stops everything.

## Status

An early personal experiment, built and tried on one Windows 11 PC.

- The Python and Rust automated tests run on that PC. Push-to-talk was tried by voice on an
  earlier build, before the merge with Freefall 0.3.0 and the rename to LookPa.
- Live mode has only been tested against a fake service.
- The macOS and Linux code comes from Freefall and was renamed. It has **not** been built or
  tested under the LookPa name (the Linux crate's tests run on Windows).
- There are no downloads, installers or automatic updates. Build it from source.

## Build and run on Windows

You need Python 3.12 or 3.13, [uv](https://docs.astral.sh/uv/) and Rust.

```powershell
uv venv --python 3.12
```

```powershell
uv pip install -e ".[local-stt]"
```

```powershell
cargo build --release --manifest-path clients/Cargo.toml -p lookpa-tray -p lookpa-windows
```

```powershell
$env:LOOKPA_PYTHON="$PWD\.venv\Scripts\python.exe"; .\clients\target\release\lookpa-tray.exe
```

Push to talk and hands-free need the speech model (download it with
`lookpa speech-model install parakeet:v3`); `lookpa doctor` says what is missing.

Modes, keys, planners and what is sent where: [docs/windows.md](docs/windows.md). Using a Claude
plan: [docs/claude-plan.md](docs/claude-plan.md).

## Credits

- [Freefall](https://github.com/walidboulanouar/freefall), the project this is built on.
  Its published benchmarks are kept unchanged in [BENCHMARKS.md](BENCHMARKS.md); they describe
  Freefall, not LookPa.
- [NVIDIA Parakeet TDT 0.6B v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3), the
  on-device speech-to-text model, licensed
  [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The model is downloaded separately
  and not included here.

## License

MIT, see [LICENSE](LICENSE). Copyright (c) 2026 Freefall contributors and
Copyright (c) 2026 Tanmay Jain (LookPa).
