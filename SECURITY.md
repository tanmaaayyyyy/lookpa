# Security

LookPa can see your screen and, in Background and Drive mode, act on your PC. Treat it like any tool
with those powers, and watch it while it works.

## Report a vulnerability

Please report it privately: on GitHub, open the **Security** tab and choose **Report a
vulnerability**. Do not open a public issue for it. This is a one-person project, so replies are
best effort.

## What LookPa does to keep you safe

- **Tells you first.** Before the first screen leaves your PC, it names who receives it.
- **Stops fast.** `Esc` twice stops everything. In Drive mode, any real click, scroll or key press by you
  stops the run. Moving the mouse stops it between steps, but not in the middle of typing.
- **Asks before risky actions.** Sending, deleting, paying, entering credentials, quitting and
  closing ask first. You answer with a physical key. A spoken "yes" approves nothing, and no answer
  means no.
- **Password fields.** The text of a field that Windows marks as a password is never read.
- **No telemetry.** Settings and logs stay on your PC. Data goes only to the planner you choose.
- **API keys** are read from environment variables. Logs never contain their values.

## What you should know

- Screenshots go to the company behind your planner. In Drive and Guide mode that can be the whole
  screen, so close anything you would not share.
- Logs and the `runs/` folder can contain what you asked and what was typed. Read them before you
  attach them to an issue.
- The safety checks reduce mistakes. They cannot rule them out: the planner can still choose the
  wrong target.
- Programs running as administrator are not covered by the stop keys.
- The Mac and Linux code is inherited from Freefall and is untested here.
