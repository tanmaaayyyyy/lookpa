"""Planner through the user's own Claude Code (`claude -p`): runs on their
Claude plan, no API key. Provider spec `claude-cli:<model>`, e.g.
`claude-cli:sonnet`, `claude-cli:haiku`, `claude-cli:opus`.

Each planner turn uses one `claude` process with every tool, MCP server,
skill and settings file switched off, so it only answers the prompt. Screen
frames travel as base64 image blocks on stdin. The key variables
(ANTHROPIC_API_KEY, ANTHROPIC_AUTH_TOKEN) are removed from the child's
environment so the plan, not an API account, is what pays. Nothing reads or
copies the user's Claude login: the official program uses it itself.

Speed: the program takes about 5 s to start, so one idle process is started
ahead of the next turn (it makes no request until it gets the turn) and a turn
ends the moment the reply is complete instead of waiting for the program's own
shutdown work (about 2-4 s). A warm turn answers in about 1-2 s. Stop (or any
error) kills the process; a spare one is killed after WARM_TTL seconds idle,
when the session ends, and when LookPa exits. Each turn counts against the
plan's usage limits. Run `lookpa claude-login` to sign in.
"""

from __future__ import annotations

import asyncio
import atexit
import base64
import json
import os
import shutil
import tempfile
import time
from typing import Any, AsyncIterator, Sequence

from ..types import Frame, Message, ToolSpec
from .base import ProviderError, StreamTiming

SIGN_IN_HINT = "Run `lookpa claude-login` (or `claude auth login`) and finish the sign-in in the window that opens."
NO_CLAUDE = (
    "Claude Code was not found. Install it (https://code.claude.com/docs/en/setup), "
    "run `lookpa claude-login` to sign in, then try again."
)
SIGNED_OUT = f"Claude Code is not signed in, or the sign-in expired. {SIGN_IN_HINT}"
STRIPPED_ENV = ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN")
TURN_TIMEOUT = 60.0  # seconds for one planner turn, process start included
WARM_TTL = 300.0  # seconds a spare idle process may wait for the next turn
LONG_SYSTEM = 24000  # a longer system prompt would not fit a Windows command line
FLAGS = [
    "-p",
    "--input-format", "stream-json",
    "--output-format", "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--tools", "",
    "--no-session-persistence",
    "--setting-sources", "",
    "--strict-mcp-config",
    "--disable-slash-commands",
    "--exclude-dynamic-system-prompt-sections",
]  # fmt: skip
_SIGNED_OUT_WORDS = (
    "not logged in",
    "log in",
    "login",
    "oauth",
    "token",
    "expired",
    "authenticat",
    "401",
    "unauthorized",
)
_LIMIT_WORDS = ("limit", "usage", "quota", "rate", "429", "overloaded", "capacity")


def find_claude() -> str | None:
    """The official program in a trusted folder (the same lookup `lookpa doctor` uses)."""
    from .. import accounts

    return accounts.find(accounts.CLIS[1])


def build_args(model: str, system: str) -> list[str]:
    args = [*FLAGS, "--model", model]
    return [*args, "--system-prompt", system] if system else args


def child_env(exe: str) -> dict[str, str]:
    """A trimmed environment for the program: no API keys, only trusted folders on PATH."""
    from . import chatgpt

    env = {k: v for k, v in chatgpt.child_env(exe).items() if k not in STRIPPED_ENV}
    if "CLAUDE_CONFIG_DIR" in os.environ:
        env["CLAUDE_CONFIG_DIR"] = os.environ["CLAUDE_CONFIG_DIR"]
    return env


def build_turn(messages: Sequence[Message], images: Sequence[Frame]) -> tuple[str, dict[str, Any]]:
    """The system prompt and the one stdin message: earlier turns as text, then the frames."""
    system = "\n\n".join(m.content for m in messages if m.role == "system")
    parts = [f"[{m.role}]\n{m.content}" if m.role == "assistant" else m.content for m in messages if m.role != "system"]
    if len(system) > LONG_SYSTEM:  # too long for a command line: send it with the turn instead
        parts.insert(0, system)
        system = ""
    content: list[dict[str, Any]] = [
        {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": base64.b64encode(f.jpeg).decode()}}
        for f in images
    ]  # fmt: skip
    content.append({"type": "text", "text": "\n\n".join(parts)})
    return system, {"type": "user", "message": {"role": "user", "content": content}}


def text_of(event: dict[str, Any]) -> str:
    """The new text in one stream-json event ("" for the rest)."""
    if event.get("type") == "stream_event":
        delta = (event.get("event") or {}).get("delta") or {}
        return delta.get("text", "") if delta.get("type") == "text_delta" else ""
    return ""


def final_text(event: dict[str, Any]) -> str:
    """The whole reply from an `assistant` event (used when no partials came)."""
    if event.get("type") != "assistant":
        return ""
    blocks = (event.get("message") or {}).get("content") or []
    return "".join(b.get("text", "") for b in blocks if isinstance(b, dict) and b.get("type") == "text")


def is_message_stop(event: dict[str, Any]) -> bool:
    return event.get("type") == "stream_event" and (event.get("event") or {}).get("type") == "message_stop"


def explain(text: str) -> str:
    """A plain message for what the program reported (signed out, limit reached, other)."""
    low = text.lower()
    if any(w in low for w in _LIMIT_WORDS) and not any(w in low for w in ("not logged in", "oauth")):
        return (
            f"Your Claude plan's usage limit is reached ({text.strip()[:160]}). "
            "Wait for it to reset, or pick another planner with --provider."
        )
    if any(w in low for w in _SIGNED_OUT_WORDS):
        return SIGNED_OUT
    return f"Claude Code: {text.strip()[:300] or 'failed'}"


def limit_reached(event: dict[str, Any]) -> str | None:
    """A `rate_limit_event` that refuses the request, as text; None otherwise."""
    info = event.get("rate_limit_info") or {}
    if event.get("type") != "rate_limit_event" or info.get("status") != "rejected":
        return None
    reset = info.get("resetsAt")
    when = f", resets {time.strftime('%H:%M', time.localtime(reset))}" if isinstance(reset, (int, float)) else ""
    return f"{info.get('rateLimitType') or 'usage'} limit{when}"


class Child:
    """One `claude` process and its empty working folder."""

    def __init__(self, proc: asyncio.subprocess.Process, cwd: str):
        self.proc, self.cwd = proc, cwd
        self.timer: asyncio.TimerHandle | None = None

    @classmethod
    async def start(cls, exe: str, args: list[str]) -> Child:
        cwd = tempfile.mkdtemp(prefix="lookpa-claude-")
        try:
            proc = await asyncio.create_subprocess_exec(
                exe, *args,
                stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
                cwd=cwd, env=child_env(exe), limit=1 << 24,
            )  # fmt: skip
        except OSError as exc:
            shutil.rmtree(cwd, ignore_errors=True)
            raise ProviderError(f"{NO_CLAUDE} ({exc.strerror or exc})") from exc
        child = cls(proc, cwd)
        LIVE.add(child)
        return child

    async def close(self) -> None:
        """Kill the process (if running), wait for it and remove its folder."""
        LIVE.discard(self)
        if self.timer:
            self.timer.cancel()
        if self.proc.returncode is None:
            try:
                self.proc.kill()
            except ProcessLookupError:
                pass
            await self.proc.wait()
        shutil.rmtree(self.cwd, ignore_errors=True)

    def kill_now(self) -> None:
        """Synchronous kill for exit handlers."""
        LIVE.discard(self)
        try:
            self.proc.kill()
        except (ProcessLookupError, OSError, RuntimeError):
            pass
        shutil.rmtree(self.cwd, ignore_errors=True)


LIVE: set[Child] = set()  # every process started and not yet closed
_spare: dict[tuple[str, str], Child] = {}  # (model, system) -> the idle process waiting for a turn


def live_count() -> int:
    return sum(1 for c in LIVE if c.proc.returncode is None)


async def _take(exe: str, model: str, system: str) -> Child:
    """The spare process for this model and system prompt, else a new one. Any other spare is dropped."""
    key = (model, system)
    for k in [k for k in _spare if k != key]:
        await _spare.pop(k).close()
    child = _spare.pop(key, None)
    if child is not None and child.proc.returncode is None:
        if child.timer:
            child.timer.cancel()
        return child
    if child is not None:
        await child.close()
    return await Child.start(exe, build_args(model, system))


async def _prepare(exe: str, model: str, system: str) -> None:
    """Start the spare for the next turn; it waits idle (no request is made) until it gets one."""
    key = (model, system)
    if key in _spare:
        return
    child = await Child.start(exe, build_args(model, system))
    if key in _spare:  # another turn got there first
        await child.close()
        return
    _spare[key] = child
    child.timer = asyncio.get_running_loop().call_later(WARM_TTL, lambda: asyncio.ensure_future(_expire(key, child)))


async def _expire(key: tuple[str, str], child: Child) -> None:
    if _spare.get(key) is child:
        del _spare[key]
    await child.close()


_STARTING: set[asyncio.Task[None]] = set()  # spare processes being started


async def shutdown() -> None:
    """Kill every process this module started (spare ones included)."""
    _spare.clear()
    for task in list(_STARTING):
        task.cancel()
    await asyncio.gather(*_STARTING, return_exceptions=True)
    for child in list(LIVE):
        await child.close()


def _kill_all_at_exit() -> None:
    for child in list(LIVE):
        child.kill_now()


atexit.register(_kill_all_at_exit)


class ClaudeCLIProvider:
    supports_images = True
    supports_audio_in = False

    def __init__(self, model: str):
        self.model = model
        self.name = f"claude-cli:{model}"
        self.timing: StreamTiming | None = None
        self._system = ""  # the system prompt of the last turn: the spare is started for it

    async def warm(self) -> None:
        """Start the spare process now when the system prompt is known (after the first turn)."""
        exe = find_claude()
        if exe and self._system:
            await _prepare(exe, self.model, self._system)

    def _prepare_next(self, exe: str, system: str) -> None:
        async def go() -> None:
            try:
                await _prepare(exe, self.model, system)
            except Exception:  # a failed spare only means the next turn starts cold
                pass

        task = asyncio.get_running_loop().create_task(go())
        _STARTING.add(task)
        task.add_done_callback(_STARTING.discard)

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        self.timing = timing = StreamTiming()
        exe = find_claude()
        if exe is None:
            raise ProviderError(NO_CLAUDE)
        system, turn = build_turn(messages, images)
        self._system = system
        child = await _take(exe, self.model, system)
        ok = False
        try:
            async for text in self._turn(child, turn, timing):
                yield text
            ok = True
        finally:
            await asyncio.shield(child.close())  # also on Stop: nothing is left running
            timing.mark_done()
        if ok:
            self._prepare_next(exe, system)

    async def _turn(self, child: Child, turn: dict[str, Any], timing: StreamTiming) -> AsyncIterator[str]:
        proc = child.proc
        assert proc.stdin and proc.stdout and proc.stderr
        try:
            proc.stdin.write((json.dumps(turn) + "\n").encode())
            await proc.stdin.drain()
            proc.stdin.close()
        except (BrokenPipeError, ConnectionResetError):
            pass  # it already exited: its exit code and message are read below
        streamed = False
        while True:
            try:
                async with asyncio.timeout(TURN_TIMEOUT):
                    raw = await proc.stdout.readline()
            except TimeoutError:
                raise ProviderError(
                    f"Claude Code gave no answer for {TURN_TIMEOUT:g} s (the Claude service may be slow or down)."
                ) from None
            if not raw:
                break
            try:
                event = json.loads(raw)
            except ValueError:
                continue
            timing.mark_headers()
            if (hit := limit_reached(event)) is not None:
                raise ProviderError(explain(hit))
            if event.get("type") == "result" and event.get("is_error"):
                raise ProviderError(explain(str(event.get("result") or "failed")))
            if event.get("type") == "assistant" and (event.get("error") or (event.get("message") or {}).get("error")):
                raise ProviderError(explain(final_text(event) or str(event.get("error"))))
            text = text_of(event)
            if not text and not streamed:
                text = final_text(event)  # no partials: the whole reply at once
            elif text:
                streamed = True
            if text:
                timing.mark_token()
                yield text
            if is_message_stop(event):
                return  # reply complete: do not wait for the program's own shutdown work
        code = await proc.wait()
        if code != 0:
            err = (await proc.stderr.read()).decode(errors="replace").strip()
            msg = explain(err)
            if msg.startswith("Claude Code:") or not err:
                msg = f"Claude Code exited with {code}: {err[:300] or SIGN_IN_HINT}"
            raise ProviderError(msg)


def create(model: str, config: Any) -> ClaudeCLIProvider:
    return ClaudeCLIProvider(model)
