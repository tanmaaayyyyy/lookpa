"""Act while still talking (audio/partials.py): a task starts from a stable
partial transcript while push to talk is still held; the final transcript at
release keeps it or upgrades it."""

import asyncio
import json

import pytest

from lookpa.audio.partials import PartialStarter, partials_enabled, same_words
from lookpa.config import Config, ConfigError, load_config
from test_early_stt import RATE, CountingSTT, voiced
from test_server import HEADER, client, send


class Seq:
    """An STT that answers each call with the next text (the last one repeats)."""

    name = "fake:seq"

    def __init__(self, *texts):
        self.texts, self.calls = list(texts), 0

    async def transcribe(self, pcm, rate):
        i = min(self.calls, len(self.texts) - 1)
        self.calls += 1
        return self.texts[i]


def starter(stt, fired, **kw):
    async def on_stable(text):
        fired.append(text)

    return PartialStarter(stt, RATE, on_stable, every_s=0.0, **kw)


def test_two_equal_partials_in_a_row_fire_once():
    async def run():
        fired = []
        p = starter(Seq("open notes", "Open the notes app.", "open the notes app", "open the notes app"), fired)
        audio = voiced(1000)
        for _ in range(6):
            p.feed(audio)
            await asyncio.sleep(0.01)
        return fired, p

    fired, p = asyncio.run(run())
    assert fired == ["open the notes app"], "case and punctuation do not matter"
    assert p.fired == "open the notes app"


def test_still_changing_or_short_text_does_not_fire():
    async def run():
        fired = []
        p = starter(Seq("open", "open the", "open the notes", "open the notes app"), fired)
        short = starter(Seq("hello there", "hello there"), fired)
        for _ in range(4):
            p.feed(voiced(1000))
            short.feed(voiced(1000))
            await asyncio.sleep(0.01)
        return fired

    assert asyncio.run(run()) == [], "each run differs from the last; two words are too few"


def test_too_little_audio_or_silence_runs_nothing():
    async def run():
        stt = CountingSTT()
        p = starter(stt, [])
        p.feed(voiced(300))
        p.feed(b"\x00\x00" * RATE)
        await asyncio.sleep(0.01)
        return stt.calls

    assert asyncio.run(run()) == []


def test_a_failing_stt_stops_trying_and_cancel_is_final():
    async def run():
        fired = []
        p = starter(CountingSTT(fail=True), fired)
        p.feed(voiced(1000))
        await asyncio.sleep(0.01)
        p.feed(voiced(1000))
        await asyncio.sleep(0.01)
        q = starter(CountingSTT(delay=1), fired)
        q.feed(voiced(1000))
        q.cancel()
        await asyncio.sleep(0.01)
        return fired, p.runs, q._task

    fired, runs, task = asyncio.run(run())
    assert fired == [] and runs == 1 and task is None


@pytest.mark.parametrize(
    "stt, mode, expected",
    [
        ("whisper:small", "auto", True),
        ("deepseek:x", "auto", False),
        ("deepseek:x", "on", True),
        ("whisper:small", "off", False),
    ],
)
def test_partials_enabled_follows_the_setting_and_where_speech_goes(stt, mode, expected):
    assert partials_enabled(Config(stt=stt, stt_partials=mode)) is expected


def test_the_setting_is_checked():
    with pytest.raises(ConfigError, match="stt_partials must be auto, on or off"):
        load_config(overrides={"stt_partials": "sometimes"})
    assert same_words("Open it!", "open  it")


async def talk_and_collect(ws, s, chunks, release_after):
    """Send `chunks` of PCM, wait `release_after` s, release; return the events seen."""
    seen, seq = [], 1

    async def reader():
        while True:
            seen.append(json.loads(await ws.recv()))

    task = asyncio.create_task(reader())
    for chunk in chunks:
        for i in range(0, len(chunk), 960):
            await ws.send(HEADER.pack(2, 0, seq) + chunk[i : i + 960])
            seq += 1
            await asyncio.sleep(0.02)  # a microphone delivers audio in real time
    await asyncio.sleep(release_after)
    before = len(seen)
    await send(ws, "input.audio.end")
    await asyncio.sleep(0.3)
    task.cancel()
    return seen, before


def titles(events):
    return [e["data"]["title"] for e in events if e["type"] == "task.updated" and e["data"].get("state") == "active"]


async def setup(s, stt, monkeypatch=None):
    s.cfg.stt_partials = "on"
    s.mode, s.target_app = "background", "FixtureApp"


def test_the_task_starts_before_the_keys_are_released(monkeypatch):
    stt = CountingSTT(text="search for jev")
    monkeypatch.setattr("lookpa.server.session.make_stt", lambda *a, **kw: stt)

    async def run():
        async with client() as (ws, s):
            await setup(s, stt)
            seen, before = await talk_and_collect(ws, s, [voiced(2000)], 0.3)
            return seen, before

    seen, before = asyncio.run(run())
    assert titles(seen[:before]) == ["search for jev"], "started while still held"
    assert titles(seen).count("search for jev") >= 1
    assert sum(e["type"] == "task.updated" and e["data"].get("title") == "search for jev" for e in seen) >= 1


def test_a_different_final_transcript_upgrades_the_running_task(monkeypatch):
    class Changing(CountingSTT):
        async def transcribe(self, pcm, rate):
            await super().transcribe(pcm, rate)
            return "search for jev" if len(pcm) < RATE * 2 * 2 else "search for jev and keep going"

    stt = Changing()
    monkeypatch.setattr("lookpa.server.session.make_stt", lambda *a, **kw: stt)

    async def run():
        async with client() as (ws, s):
            await setup(s, stt)
            handled = []
            original = s.reconcile_partial

            async def spy(text):
                handled.append((s.partial_text, text, await original(text)))
                return handled[-1][2]

            s.reconcile_partial = spy
            seen, before = await talk_and_collect(ws, s, [voiced(2000)], 0.3)
            return seen, before, s, handled

    seen, before, s, handled = asyncio.run(run())
    assert titles(seen[:before]) == ["search for jev"]
    assert [(a, b) for a, b, _ in handled] == [("search for jev", "search for jev and keep going")]
    assert s.partial_text is None
    assert handled[0][2] is True, "the running task was handed the full request"


def test_cloud_speech_and_drive_mode_never_start_early(monkeypatch):
    stt = CountingSTT(text="search for jev")
    monkeypatch.setattr("lookpa.server.session.make_stt", lambda *a, **kw: stt)

    async def run():
        async with client() as (ws, s):
            seen, before = await talk_and_collect(ws, s, [voiced(2000)], 0.2)  # auto + fake STT: off
            assert titles(seen[:before]) == []
            s.cfg.stt_partials = "on"
            s.mode = "drive"
            seen, before = await talk_and_collect(ws, s, [voiced(2000)], 0.2)
            return titles(seen[:before])

    assert asyncio.run(run()) == []
