# Contributing

Thanks for helping. LookPa acts on people's computers, so a few rules keep it safe.

## Set up (Windows)

```powershell
uv venv --python 3.12
```

```powershell
uv pip install -e ".[dev]"
```

## Run the tests

```powershell
.\.venv\Scripts\python.exe -m pytest
```

```powershell
$env:LOOKPA_PYTHON="$PWD\.venv\Scripts\python.exe"; cargo test --locked --manifest-path clients/Cargo.toml
```

GitHub runs the Windows and Python checks on every pull request. The Mac and Linux code comes from
Freefall and is not checked here.

## Rules

1. **Tests stay offline.** No network, no real clicks or keys. Use the fake providers.
2. **Dry run stays the default** on the command line. Anything that acts goes through the safety gate.
3. **The safety gate only gets stricter.** Explain any change to it.
4. **No telemetry.**
5. **Pin exact versions** of new dependencies and say why they are needed.
6. **No secrets or personal data** in code, tests or history.

## Good places to start

- Try LookPa on more than one monitor and report what happens.
- Simplify the setup steps.
- Report requests that go wrong: what you said, which mode, which planner.

The brain is Python (`src/lookpa/`). The Windows client and tray are Rust (`clients/`, layout in
[clients/MONOREPO.md](clients/MONOREPO.md)). Changes that also help the original project are worth
offering to [Freefall](https://github.com/walidboulanouar/freefall) too.
