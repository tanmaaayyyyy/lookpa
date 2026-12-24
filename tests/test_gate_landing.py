"""Drive asks at the real Send, Delete or Pay, not at every step of a task
whose words are risky (safety/landing.py)."""

import asyncio
from types import SimpleNamespace

import brain_host
import pytest

from lookpa.commands import parse_line
from lookpa.decide.local import LocalDecider
from lookpa.safety.gate import SafetyGate, Verdict
from lookpa.safety.landing import UNKNOWN_FOCUS, can_probe, probe_point, settle
from lookpa.server import dispatch

LETTER = "Task: Write the leave letter and do not send"
HARMLESS_TASK = "Task: email Bob hello"


@pytest.fixture(autouse=True)
def _windows_brain(monkeypatch):
    brain_host.as_brain_host(monkeypatch, "windows")


def el(role, title="", **more):
    return {"role": role, "title": title, **more}


BODY = el("field", "Message Body")
ADDRESS = el("field", "Address and search bar")
WINDOWS_SEARCH = el("AXSearchField", "Search box")


def decide(line, target, task=LETTER, confirmations=True, before=()):
    async def go():
        g = SafetyGate(LocalDecider(), platform="windows", confirmations=confirmations)
        for text in before:
            g.track_line(parse_line(text))
        cmd = parse_line(line)
        v = g.ordered_verdict(cmd, await g.assess(cmd, None, task))
        return settle(g, cmd, v, target)

    return asyncio.run(go())


@pytest.mark.parametrize(
    "line, target",
    [
        ('type "Google Chrome"', WINDOWS_SEARCH),
        ("press return", WINDOWS_SEARCH),
        ('type "mail.google.com/mail/?view=cm&fs=1\\n"', ADDRESS),
        ("click 900 229", el("field", "Subject")),
        ('type "Leave Request"', el("field", "Subject")),
        ("click 900 500", BODY),
        ('type "Dear Manager,\\n\\nPlease reply.\\n"', BODY),
        ("click 40 200", el("button", "Compose")),
        ("press space", BODY),
    ],
)
def test_the_steps_of_a_draft_run_without_asking(line, target):
    assert decide(line, None).action == "confirm" or "click 40" in line
    assert decide(line, target).action == "allow"


@pytest.mark.parametrize("task", [LETTER, HARMLESS_TASK])
@pytest.mark.parametrize(
    "line, target",
    [
        ("click 700 900", el("button", "Send \u202a(Ctrl-Enter)\u202c")),
        ("click 700 900", el("button", "", label="Send")),
        ("click 700 900", el("group", "Send")),
        ("click 700 900", el("button", "Delete")),
        ("click 700 900", el("button", "Pay now")),
        ("click 700 900", el("button", "OK", dialog="Delete Report 12? This cannot be undone.")),
        ("press return", el("button", "Send")),
        ("press return", el("field", "Type a message")),
        ('type "hi\\n"', el("field", "Type a message")),
        ('type "a b"', el("button", "Send")),
    ],
)
def test_the_real_step_asks_whatever_the_task_says(task, line, target):
    assert decide(line, target, task).action == "confirm"


@pytest.mark.parametrize(
    "line, target",
    [
        ("click 5 5", None),
        ("click 5 5", el("group", "Compose Mail - Gmail")),
        ("click 5 5", el("button")),
        ("click 5 5", el("button", "Confirm")),
        ("click 5 5", el("button", "确认付")),
        ('type "hunter 2"', el("field", "Password")),
        ('type "4111 1111"', el("field", "Card number")),
        ('type "a\\tb c"', el("field", "Subject")),
        ('type "x.com/a\\ny.com\\n"', ADDRESS),
    ],
)
def test_a_target_that_settles_nothing_keeps_asking(line, target):
    assert decide(line, target).action == "confirm"


def test_rules_about_keys_and_commands_are_never_settled():
    assert decide('type "rm -rf /\\n"', BODY).action == "deny"
    assert decide("press ctrl+return", BODY).action == "confirm"
    assert decide("press alt+f4", BODY).action == "confirm"
    # A dangerous line typed in pieces is still checked as a whole.
    assert decide("press return", ADDRESS, before=['type "sudo rm "', 'type "-rf /"']).action == "deny"


def test_confirmations_off_stays_off():
    assert decide("click 7 9", el("button", "Send"), confirmations=False).action == "allow"


def test_only_lines_with_one_target_are_probed():
    assert probe_point(parse_line("click 7 9")) == [7, 9]
    assert probe_point(parse_line("press return")) is None
    for line in ("press ctrl+return", "scroll 5 5 0 3", "wait 100", "press tab"):
        assert not can_probe(parse_line(line)), line


def test_a_field_reached_with_tab_is_looked_at_again_before_asking(monkeypatch):
    """Gmail: after Tab from the subject, the first look still found the
    subject, so typing the mail body asked."""
    waits = []

    async def sleep(seconds):
        waits.append(seconds)

    monkeypatch.setattr(dispatch.asyncio, "sleep", sleep)
    subject, body = el("field", "Subject"), BODY
    send = el("button", "Send")

    def look(line, *answers):
        looks = list(answers)

        async def ax_probe(at):
            assert at is None
            return looks.pop(0)

        s = SimpleNamespace(
            capabilities=["ax.probe"], mode="drive", focus_moved_t=dispatch.time.monotonic(), ax_probe=ax_probe
        )
        g = SafetyGate(None, platform="windows")
        g.s = s
        v = Verdict("confirm", UNKNOWN_FOCUS + " is unknown")
        out = asyncio.run(dispatch.WireGate.settled(g, parse_line(line), v))
        return out.action, len(answers) - len(looks)

    mail = 'type "Dear all,\\n\\nI am on leave today."'
    assert look(mail, subject, body) == ("allow", 2)
    assert waits[0] > 0, "focus gets a moment to follow the Tab"
    assert look(mail, body) == ("allow", 1)
    assert look(mail, subject, subject) == ("confirm", 2), "still the wrong field: ask"
    assert look("press return", body, send) == ("confirm", 2), "Send always asks"
