"""Speech-to-text does not know the name LookPa: clear mishearings are
corrected, ordinary words and other people's names are not."""

import pytest

from lookpa.audio.utterance import clean_transcript, is_stop


@pytest.mark.parametrize(
    ("heard", "text"),
    [
        ("Hello from Lukpa.", "Hello from LookPa."),
        ("Hello from Lukpa, not Loka.", "Hello from LookPa, not Loka."),
        ("open notepad and type hello from Loka", "open notepad and type hello from LookPa"),
        ("Hey Loka, open Notepad", "Hey LookPa, open Notepad"),
        ("Loka open Notepad", "LookPa open Notepad"),
        ("Look pa, what is this?", "LookPa, what is this?"),
        ("lookpah is great", "LookPa is great"),
        ("Lokpa's menu", "LookPa's menu"),
        ("lookpa", "LookPa"),
        ("LookPa is ready", "LookPa is ready"),
    ],
)
def test_a_clear_mishearing_becomes_lookpa(heard, text):
    assert clean_transcript(heard) == text


@pytest.mark.parametrize(
    "said",
    [
        "Write to Loka that I am late",
        "Open the email from Loka",
        "Loka is my friend, write to her",
        "Hey Luka, open the door",
        "Hello from Luca",
        "Look up the weather in Lucca",
        "look, pa is here",
        "Look at the page",
        "look park",
        "turn on the lock, please",
        "look PA laws up",
        "lookup a word",
        "Book a table at La Lupa",
        "go to lookpa.com and mail lukpa@example.com or me@lukpa",
        "open lookpa-windows",
    ],
)
def test_words_names_and_addresses_stay_as_said(said):
    assert clean_transcript(said) == said


def test_a_misheard_name_does_not_get_in_the_way_of_stop():
    assert is_stop("Lukpa, stop")
    assert is_stop("Hey Loka, stop")
