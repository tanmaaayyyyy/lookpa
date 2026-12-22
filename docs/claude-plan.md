# Use your Claude plan as the planner (`claude-cli:`)

Freefall can use the planner on your own Claude Pro or Max plan, with no API key, by running Anthropic's official `claude` program for you.

## Sign in (once)

```powershell
freefall claude-login
```

This checks `claude auth status`. If you are signed out it opens the official `claude auth login` in its own window; finish the sign-in there. Freefall never sees, reads, stores or passes your sign-in: only the official program handles it. (Install it first if needed: https://code.claude.com/docs/en/setup)

## Start Freefall with it

```powershell
freefall serve --provider claude-cli:sonnet
```

Models: `claude-cli:haiku` (fastest), `claude-cli:sonnet`, `claude-cli:opus`. `freefall doctor` shows whether Claude is signed in.

## What you should know

- **Screenshots go to Anthropic**, like any Claude request: each planner turn sends the current screen image and the task text through the `claude` program.
- **It uses your plan's limits.** Every turn counts against the 5-hour and weekly usage limits of your plan, shared with Claude chat and Claude Code. A long task can use a lot. When the limit is reached Freefall says so and stops; it resumes after the reset, or pick another `--provider`.
- **Speed:** about 1-2 s per turn once warm (one idle `claude` process is kept ready for the next turn and killed after 5 minutes idle, or when Freefall quits). The first turn can take about 2-6 s.
- **Stop** kills the running `claude` process at once.
- **Terms:** Freefall runs the official, unmodified `claude` program that you signed in yourself, on your own computer, for your own use. Anthropic does not allow an app to collect Claude sign-ins or route other people's requests through plan credentials, and the plan limits assume ordinary individual use ([Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance)). Do not share one signed-in PC as a service for others. If Anthropic changes these terms, they win over this page.
- `claude --bare` is not used: it ignores the plan sign-in and needs an API key.
