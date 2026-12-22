"""Planners that start a local process are warmed while the user speaks."""

import pytest

from freefall.config import split_spec
from freefall.server.session import WARM_VENDORS


@pytest.mark.parametrize("spec", ["chatgpt:gpt-x", "codex", "claude-cli:sonnet", "claude-code:haiku"])
def test_local_process_planners_are_warmed(spec):
    assert split_spec(spec)[0] in WARM_VENDORS


@pytest.mark.parametrize("spec", ["openai:gpt-x", "gemini:flash"])
def test_http_planners_are_not(spec):
    assert split_spec(spec)[0] not in WARM_VENDORS
