"""Act while still talking: while push to talk is held, transcribe what has
been said so far every `every_s`, and when two runs in a row give the same
words (the speaker paused or is slowing down), call `on_stable(text)` once so
the task can start before the keys are released.

The final transcript at release still decides: the session keeps the task
when it matches, hands the brain the full request when it differs
(Brain.add_utterance), and the safety gate checks every command either way.

`stt_partials` in the config: "auto" (default) only for speech-to-text that
stays on this computer; "on" for any vendor (a cloud service is then called
about twice a second while the keys are held); "off" never.
"""

from __future__ import annotations

import asyncio
import re
import time
from collections.abc import Awaitable, Callable
from dataclasses import dataclass

from .early import check_mode
from .stt import STT, voice_stays_local
from .utterance import clean_transcript, heard_speech
from .vad import rms_dbfs

MODES = ("auto", "on", "off")


def partials_enabled(config) -> bool:
    """Whether `config` asks for partial transcripts with its speech-to-text."""
    mode = check_mode(getattr(config, "stt_partials", "auto"))
    if mode == "off":
        return False
    if mode == "on":
        return True
    try:
        return voice_stays_local(config)
    except Exception:
        return False


def words(text: str) -> list[str]:
    return re.findall(r"\w+", text.lower())


def same_words(a: str, b: str) -> bool:
    return words(a) == words(b)


@dataclass
class PartialStarter:
    """Feed it the recording as it grows; it calls `on_stable` at most once."""

    stt: STT
    rate: int
    on_stable: Callable[[str], Awaitable[None]]
    every_s: float = 0.35
    pause_ms: int = 250  # quiet at the end of a run's audio that counts as a pause
    pause_db: float = -45.0
    min_s: float = 0.8  # of audio before the first run
    min_words: int = 3
    fired: str | None = None
    runs: int = 0
    _last_start: float = float("-inf")
    _previous: str = ""
    _task: asyncio.Task | None = None

    def feed(self, audio: bytes | bytearray | Callable[[], bytes]) -> None:
        """Call after each chunk; `audio` is the whole recording so far (or a
        function returning it: it is copied only when a run starts)."""
        if self.fired is not None or (self._task is not None and not self._task.done()):
            return
        now = time.monotonic()
        if now - self._last_start < self.every_s:
            return
        pcm = audio() if callable(audio) else bytes(audio)
        if len(pcm) < self.min_s * self.rate * 2 or not heard_speech(pcm, self.rate):
            return
        try:
            loop = asyncio.get_running_loop()
        except RuntimeError:
            return
        self._last_start = now
        self.runs += 1
        self._task = loop.create_task(self._run(pcm, self._paused(pcm)))

    def _paused(self, pcm: bytes) -> bool:
        """The recording ends in quiet: the speaker has stopped for now."""
        tail = pcm[-(self.rate * self.pause_ms // 1000 * 2) :]
        return len(tail) >= 2 and rms_dbfs(tail) < self.pause_db

    async def _run(self, pcm: bytes, paused: bool = False) -> None:
        try:
            text = clean_transcript(await self.stt.transcribe(pcm, self.rate))
        except asyncio.CancelledError:
            raise
        except Exception:
            self.fired = ""  # a failing STT is the release path's to report
            return
        stable = bool(text) and (paused or same_words(text, self._previous)) and len(words(text)) >= self.min_words
        self._previous = text
        if stable and self.fired is None:
            self.fired = text
            await self.on_stable(text)

    def cancel(self) -> None:
        self.fired = self.fired if self.fired is not None else ""
        task = self._task
        if task is not None and not task.done():
            task.cancel()
        self._task = None
