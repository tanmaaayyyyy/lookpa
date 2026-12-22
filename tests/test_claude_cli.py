"""The Claude Code planner (providers/claude_cli.py): arguments, the stdin turn,
stream-json parsing, and a stand-in `claude` program for the process plumbing."""

import asyncio
import json
import os
import sys
import time

import pytest

from freefall.providers import claude_cli, get_provider
from freefall.providers.base import ProviderError
from freefall.types import Frame, Message


def frame():
    return Frame(jpeg=b"\xff\xd8abc", width=10, height=10, t=0.0)


def test_the_spec_resolves_and_needs_a_model():
    assert get_provider("claude-cli:sonnet").name == "claude-cli:sonnet"
    assert get_provider("claude-code:haiku").model == "haiku"
    with pytest.raises(ValueError, match="needs a model"):
        get_provider("claude-cli:")


def test_every_tool_and_setting_is_off_and_the_model_and_system_are_passed():
    args = claude_cli.build_args("opus", "be brief")
    assert args[args.index("--tools") + 1] == ""
    assert args[args.index("--setting-sources") + 1] == ""
    for flag in ("--no-session-persistence", "--strict-mcp-config", "--disable-slash-commands"):
        assert flag in args
    assert args[args.index("--model") + 1] == "opus"
    assert args[args.index("--system-prompt") + 1] == "be brief"
    assert "--system-prompt" not in claude_cli.build_args("opus", "")


def test_the_turn_carries_the_system_prompt_history_and_frames():
    system, turn = claude_cli.build_turn(
        [Message("system", "S1"), Message("user", "open it"), Message("assistant", "ok"), Message("user", "now type")],
        [frame()],
    )
    assert system == "S1"
    blocks = turn["message"]["content"]
    assert blocks[0]["type"] == "image" and blocks[0]["source"]["media_type"] == "image/jpeg"
    assert blocks[-1]["text"] == "open it\n\n[assistant]\nok\n\nnow type"


def test_partial_text_and_the_final_message_are_read():
    delta = {"type": "stream_event", "event": {"delta": {"type": "text_delta", "text": "hi"}}}
    assert claude_cli.text_of(delta) == "hi"
    assert claude_cli.text_of({"type": "system"}) == ""
    final = {"type": "assistant", "message": {"content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}]}}
    assert claude_cli.final_text(final) == "ab" and claude_cli.final_text(delta) == ""


STAND_IN = """
import json, os, sys, time
with open({log!r}, "a") as f:
    f.write(str(os.getpid()) + "\\n")
turn = json.loads(sys.stdin.readline())
assert turn["type"] == "user"
mode = {mode!r}
def say(**e):
    print(json.dumps(e), flush=True)
def delta(t):
    say(type="stream_event", event={{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": t}}}})
if mode == "partials":
    for t in ("click ", "10 20"):
        delta(t)
    say(type="assistant", message={{"content": [{{"type": "text", "text": "click 10 20"}}]}})
elif mode == "whole":
    say(type="assistant", message={{"content": [{{"type": "text", "text": "done"}}]}})
elif mode == "error":
    say(type="result", is_error=True, result="Not logged in")
elif mode == "limit":
    say(type="rate_limit_event", rate_limit_info={{"status": "rejected", "rateLimitType": "five_hour", "resetsAt": 1900000000}})
elif mode == "assistant-error":
    say(type="assistant", error="rate_limit", message={{"content": [{{"type": "text", "text": "You've hit your limit"}}]}})
elif mode == "pid":
    delta(str(os.getpid()))
    say(type="stream_event", event={{"type": "message_stop"}})
    time.sleep(60)
elif mode == "hang":
    time.sleep(60)
else:
    sys.stderr.write("boom"); sys.exit(3)
"""


def use_stand_in(tmp_path, monkeypatch, mode):
    script = tmp_path / "claude.py"
    script.write_text(STAND_IN.format(mode=mode, log=str(tmp_path / 'started.txt')))
    monkeypatch.setattr(claude_cli, "find_claude", lambda: sys.executable)
    monkeypatch.setattr(claude_cli, "build_args", lambda model, system: [str(script)])


def run_stand_in(tmp_path, monkeypatch, mode):
    use_stand_in(tmp_path, monkeypatch, mode)

    async def go():
        p = claude_cli.create("haiku", None)
        try:
            return [d async for d in p.stream([Message("user", "go")], images=[frame()])], p
        finally:
            await claude_cli.shutdown()

    return asyncio.run(go())


def test_partials_stream_once_not_twice(tmp_path, monkeypatch):
    out, p = run_stand_in(tmp_path, monkeypatch, "partials")
    assert out == ["click ", "10 20"]
    assert p.timing.first_token_at is not None and p.timing.done_at is not None


def test_a_reply_without_partials_arrives_whole(tmp_path, monkeypatch):
    assert run_stand_in(tmp_path, monkeypatch, "whole")[0] == ["done"]


@pytest.mark.parametrize(
    "mode, text",
    [
        ("error", "not signed in"),
        ("limit", "usage limit is reached"),
        ("assistant-error", "usage limit is reached"),
        ("crash", "exited with 3: boom"),
    ],
)
def test_errors_name_the_problem(tmp_path, monkeypatch, mode, text):
    with pytest.raises(ProviderError, match=text):
        run_stand_in(tmp_path, monkeypatch, mode)
    assert claude_cli.live_count() == 0


def test_explain_tells_signed_out_from_limit_from_other():
    assert "freefall claude-login" in claude_cli.explain("OAuth session expired")
    assert "usage limit" in claude_cli.explain("You've hit your limit - resets 3pm")
    assert claude_cli.explain("weird").startswith("Claude Code: weird")


def test_a_missing_program_says_how_to_install_it(monkeypatch):
    monkeypatch.setattr(claude_cli, "find_claude", lambda: None)

    async def go():
        return [d async for d in claude_cli.create("haiku", None).stream([Message("user", "x")])]

    with pytest.raises(ProviderError, match="not found"):
        asyncio.run(go())


def test_the_turn_ends_at_message_stop_and_the_next_one_uses_the_spare_process(tmp_path, monkeypatch):
    use_stand_in(tmp_path, monkeypatch, "pid")

    async def go():
        p = claude_cli.create("haiku", None)
        try:
            t = time.monotonic()
            first = [d async for d in p.stream([Message("user", "go")])]
            assert time.monotonic() - t < 20  # did not wait for the 60 s sleep
            await asyncio.sleep(1.0)  # the spare starts in the background
            assert claude_cli._spare[("haiku", "")].proc.returncode is None
            started = set((tmp_path / "started.txt").read_text().split())
            second = [d async for d in p.stream([Message("user", "again")])]
            return first, second, started
        finally:
            await claude_cli.shutdown()

    first, second, started = asyncio.run(go())
    assert len(started) == 2 and first[0] in started  # the cold one and the spare
    assert second[0] in started and second != first  # the second turn ran in the spare
    assert claude_cli.live_count() == 0


def test_stop_kills_the_process(tmp_path, monkeypatch):
    use_stand_in(tmp_path, monkeypatch, "hang")

    async def go():
        p = claude_cli.create("haiku", None)

        async def consume():
            async for _ in p.stream([Message("user", "go")]):
                pass

        task = asyncio.create_task(consume())
        for _ in range(100):
            await asyncio.sleep(0.05)
            if claude_cli.live_count():
                break
        assert claude_cli.live_count() == 1
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task
        left = claude_cli.live_count()
        await claude_cli.shutdown()
        return left

    assert asyncio.run(go()) == 0


def test_a_silent_program_times_out_with_a_clear_message(tmp_path, monkeypatch):
    monkeypatch.setattr(claude_cli, "TURN_TIMEOUT", 0.5)
    with pytest.raises(ProviderError, match="no answer for 0.5 s"):
        run_stand_in(tmp_path, monkeypatch, "hang")
    assert claude_cli.live_count() == 0


def test_the_child_environment_has_no_api_keys(monkeypatch):
    monkeypatch.setenv("ANTHROPIC_API_KEY", "x")
    monkeypatch.setenv("ANTHROPIC_AUTH_TOKEN", "y")
    env = claude_cli.child_env(sys.executable)
    assert "ANTHROPIC_API_KEY" not in env and "ANTHROPIC_AUTH_TOKEN" not in env


def test_login_opens_the_official_sign_in_and_never_carries_keys(monkeypatch):
    from freefall import accounts

    seen = {}

    class FakePopen:
        def __init__(self, argv, **kw):
            seen.update(argv=argv, **kw)

        def wait(self, timeout=None):
            return 0

    monkeypatch.setenv("ANTHROPIC_API_KEY", "k")
    monkeypatch.setattr(accounts, "find", lambda cli, env=None, home=None: "C:/x/claude.exe")
    monkeypatch.setattr(accounts.subprocess, "Popen", FakePopen)
    assert accounts.login(accounts.CLIS[1])
    assert seen["argv"] == ["C:/x/claude.exe", "auth", "login"]
    assert "ANTHROPIC_API_KEY" not in seen["env"]
    assert not accounts.login(accounts.CLIS[0])  # only the Claude CLI has a sign-in here


@pytest.mark.parametrize(
    "states, code",
    [(["missing"], 1), (["signed-in"], 0), (["signed-out", "signed-in"], 0), (["signed-out", "signed-out"], 1)],
)
def test_claude_login_command(monkeypatch, capsys, states, code):
    from freefall import accounts, cli

    seq = iter(states)
    ran = []
    monkeypatch.setattr(accounts, "check", lambda c: next(seq))
    monkeypatch.setattr(accounts, "login", lambda c: ran.append(1) or True)
    assert cli.main(["claude-login"]) == code
    assert bool(ran) == (len(states) == 2)  # the sign-in opens only when signed out
    assert "claude-cli:sonnet" in capsys.readouterr().out or code == 1
