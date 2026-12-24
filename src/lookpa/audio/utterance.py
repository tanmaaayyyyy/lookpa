"""What a push-to-talk recording asks for, before anything is planned.

  heard_speech(pcm, rate)   False for silence: nothing is transcribed (or sent
                            to a cloud speech service) for a recording without
                            a single loud enough moment
  clean_transcript(text)    drops the non-speech tags speech-to-text writes for
                            noise ("[BLANK_AUDIO]", "(coughing)", "[gunshot]", "♪")
                            and spells LookPa's own name right (`fix_name`)
  is_stop(text)             True when the whole utterance is a stop word
                            ("stop", "arrête", "توقف" ...): the session stops
                            the running task instead of starting a new one

Stop words are whole utterances only, so "stop the timer" stays a task.
"""

from __future__ import annotations

import re
import unicodedata

from .vad import rms_dbfs

# Quieter than this in every 30 ms window: digital or near silence. Far below
# speech from any microphone (about -40 to -15 dBFS), so a quiet speaker
# still gets through; a noisy room does too and is left to the transcript check.
SILENCE_DBFS = -55.0
_WINDOW_S = 0.03


def heard_speech(pcm: bytes, rate: int) -> bool:
    step = max(2, int(rate * _WINDOW_S) * 2)
    return any(rms_dbfs(pcm[i : i + step]) > SILENCE_DBFS for i in range(0, len(pcm), step))


# [BLANK_AUDIO], [ Silence ], (coughs), (music), *laughs*, ♪ ... ♪
_TAGS = re.compile(r"\[[^\]]*\]|\([^)]*\)|\*[^*]*\*|[♪♫]+")


def clean_transcript(text: str) -> str:
    """The spoken words only; "" when the transcript holds nothing but noise tags."""
    words = _TAGS.sub(" ", text or "")
    if not any(unicodedata.category(ch)[0] in "LN" for ch in words):
        return ""
    return fix_name(" ".join(words.split()))


# Speech-to-text does not know the name LookPa. No word or usual name is
# spelled like these, so they are corrected wherever they are: "Lukpa",
# "Lookpah", "look pa". Not inside an address, file name or longer word.
_NOT_IN_NAME = r"(?<![\w@./\\-])"
_NAME_ENDS = r"(?![\w@/\\-]|\.\w)"
_NAME_HEARD = re.compile(
    rf"{_NOT_IN_NAME}l(?:oo|ou|u|o)(?:ck|c|k)(?:[pb]p?(?:ah|a)|[ -]pah?){_NAME_ENDS}",
    re.IGNORECASE,
)
# These can be a person's name or a word, so they are LookPa only where
# LookPa is plainly meant: called at the start and told to do something, or
# signing a greeting ("say hello from Loka"). Luka and Luca never are.
_MAYBE = r"(?:loka|looka|lopa|loopa|lupa|lukka)"
_ORDERS = (
    r"open|close|type|write|click|press|go to|search|find|show|play|start|stop|send|scroll|take|make|create|"
    r"copy|paste|delete|read|tell|draw|explain|help|can you|could you|will you|please|cancel|turn|switch|save|"
    r"launch|reply|summari[sz]e"
)
_CALLED = re.compile(rf"^((?:(?:hey|ok|okay)[, ]+)?){_MAYBE}(?=[,.!]? +(?:{_ORDERS})\b)", re.IGNORECASE)
_SIGNED = re.compile(rf"\b((?:hello|hi|hey|greetings) from ){_MAYBE}{_NAME_ENDS}", re.IGNORECASE)


def fix_name(text: str) -> str:
    """LookPa's own name where speech-to-text clearly misheard it. "PA" in
    capitals ("look PA") is left alone, and so is a "Loka" said beside a
    LookPa that was understood ("LookPa, not Loka")."""
    fixed = _NAME_HEARD.sub(lambda m: m[0] if m[0].endswith((" PA", "-PA")) else "LookPa", text)
    if "LookPa" in fixed:
        return fixed
    return _SIGNED.sub(r"\1LookPa", _CALLED.sub(r"\1LookPa", fixed))


def _norm(text: str) -> str:
    """Lower case, no punctuation except ' and -, no combining marks (Arabic
    short vowels, decomposed accents), single spaces."""
    s = unicodedata.normalize("NFD", text.replace("’", "'").lower())
    s = "".join(
        " " if unicodedata.category(ch)[0] == "P" and ch not in "'-" else ch
        for ch in s
        if unicodedata.category(ch) != "Mn"
    )
    return " ".join(s.split()).strip(" '-")


_STOP_WORDS = {
    # English
    "stop",
    "stop it",
    "stop now",
    "stop that",
    "stop stop",
    "cancel",
    "cancel that",
    "cancel it",
    "abort",
    "halt",
    "never mind",
    "nevermind",
    "freeze",
    # French
    "arrête",
    "arrete",
    "arrêtez",
    "arretez",
    "arrête-toi",
    "arrête toi",
    "arrête ça",
    "stoppe",
    "annule",
    "annuler",
    # Spanish, Portuguese
    "para",
    "pare",
    "detente",
    "alto",
    "cancela",
    "basta",
    "parar",
    # German
    "stopp",
    "abbrechen",
    "aufhören",
    "hör auf",
    # Arabic (with and without the article and hamza forms)
    "توقف",
    "وقف",
    "قف",
    "أوقف",
    "اوقف",
    "كفى",
    "إلغاء",
    "الغاء",
    "ألغ",
    "الغ",
    # Hindi, Chinese, Japanese, Korean, Russian
    "रुको",
    "बंद करो",
    "रुक जाओ",
    "停",
    "停止",
    "停下",
    "别动",
    "取消",
    "止めて",
    "やめて",
    "ストップ",
    "止まれ",
    "멈춰",
    "그만",
    "정지",
    "стоп",
    "остановись",
    "хватит",
    "отмена",
}
_STOP_WORDS = {_norm(w) for w in _STOP_WORDS}
_POLITE = r"hey|ok|okay|please|lookpa|s'il te plait|por favor|bitte|من فضلك"
_LEAD = re.compile(rf"^(?:(?:{_POLITE})\s+)+")
_TRAIL = re.compile(rf"(?:\s+(?:{_POLITE}))+$")


def is_stop(text: str) -> bool:
    s = _norm(clean_transcript(text))
    s = _TRAIL.sub("", _LEAD.sub("", s)).strip()
    if s in _STOP_WORDS:
        return True
    # "stop, stop" / "arrête arrête"
    parts = s.split()
    return len(parts) in (2, 3) and len(set(parts)) == 1 and parts[0] in _STOP_WORDS
