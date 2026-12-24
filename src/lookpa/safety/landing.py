"""What a line really lands on, read from the screen just before it runs.

The offline risk check reads words. For a pixel click, a Return or typed text
it knows no target, so it judged the whole task: "write the letter, do not
send" asked before every click, while "email Bob hello" clicked Send without
asking. A client with the `ax.probe` capability names the one element under
the click, or the one with keyboard focus, and `settle` decides from that:

- a target that sends, deletes, pays or signs in asks, whatever the score;
- a target known to be harmless (a text box, a named link or button) runs;
- anything it cannot name keeps the verdict it had.

It never touches a deny, a key combo rule, a held key or a rule about the
typed text itself, and names stay untrusted app text: a name can only settle
a verdict that came from the offline word list or an unknown target.
"""

from __future__ import annotations

import re

from ..commands import Command, element_names
from ..decide.local import risky
from .gate import (
    FOCUS_KEYS,
    SENSITIVE_FIELD,
    TEXT_INPUT_ROLES,
    SafetyGate,
    Verdict,
    has_line_break,
    leaves_field_at,
    readings,
    search_or_address_field,
)

CLICK_VERBS = ("click", "double")
MULTILINE_REASON = "multiline text presses Return"
UNKNOWN_FOCUS = "the focused element"
# Roles with a purpose of their own: a name on one says what a click does.
NAMED_ROLES = {"button", "link", "tab", "menuitem", "cell", "row", "checkbox", "radio", "slider", "text", "image"}
# Containers: their name is a page or window title, not what a click does. A
# short one may still be a web button without a role ("Send").
CONTAINER_NAME_MAX = 40
# Names that carry out whatever the task is about without saying it: "Confirm"
# on a payment page. They never settle a doubtful verdict.
COMMITS = re.compile(
    r"\b(ok(?:ay)?|yes|confirm|continue|proceed|next|done|apply|accept|agree|allow|finish|complete|"
    r"book|order|subscribe|donate|archive|clear|discard|empty|move|save|share|invite|join|upload|"
    r"install|download|run|execute|reset|approve|authori[sz]e|close|quit|"
    r"weiter|bestätigen|ja|continuer|confirmer|oui|valider|continuar|confirmar|aceptar|aceitar|sim|sí|"
    r"продолжить|подтвердить|да)\b|"
    # Scripts without word boundaries: anywhere in the name.
    r"تأكيد|متابعة|نعم|पुष्टि|जारी|हाँ|确认|確認|继续|繼續|确定|確定|続行|はい|확인|계속|예",
    re.I,
)
# Text areas where a line break only starts a new line: a mail body (Gmail,
# Outlook) and Notepad. A chat box ("Type a message") is not one of these.
NEWLINE_AREAS = re.compile(r"^(message body|text editor)\b", re.I)


def can_probe(cmd: Command) -> bool:
    """A line whose one target the client can name."""
    if cmd.verb in CLICK_VERBS:
        return "x" in cmd.args
    if cmd.verb == "press":
        keys = set(cmd.args["keys"])
        return len(keys) == 1 and keys <= FOCUS_KEYS
    return cmd.verb == "type"


def probe_point(cmd: Command) -> list[int] | None:
    """The clicked point in frame pixels; None for the focused element."""
    return [cmd.args["x"], cmd.args["y"]] if cmd.verb in CLICK_VERBS else None


def is_text_input(el: dict) -> bool:
    return str(el.get("role") or "") in TEXT_INPUT_ROLES


def names_target(el: dict | None) -> bool:
    """The answer names one control, so asking again would not say more."""
    return el is not None and (is_text_input(el) or (el.get("role") in NAMED_ROLES and bool(element_names(el))))


def _settleable(gate: SafetyGate, cmd: Command, v: Verdict) -> bool:
    """The verdict came from a missing target, not from a rule or from a
    decider that saw the screen."""
    if gate.held_keys() or gate.mouse_held() or gate.line_check(cmd) is not None:
        return False
    rule = gate.rule_check(cmd)
    if rule is not None:
        return rule.reason == MULTILINE_REASON
    if v.reason.startswith((UNKNOWN_FOCUS, "target is ")):
        return True
    return (v.backend or "").startswith("local")


def _sensitive(el: dict) -> bool:
    return any(SENSITIVE_FIELD.search(r) for n in element_names(el) for r in readings(n))


def _types_safely(cmd: Command, el: dict) -> bool:
    """Typing this into `el` only leaves text in it (or searches)."""
    text = cmd.args["text"]
    if not is_text_input(el) or leaves_field_at(text) >= 0:
        return False
    if search_or_address_field(el):
        body = text.rstrip("\r\n")
        # One Return at the end opens the address or searches.
        return not has_line_break(body) and not (body != text and risky(body))
    if _sensitive(el):
        return False
    return not has_line_break(text) or any(NEWLINE_AREAS.search(n) for n in element_names(el))


def _presses_safely(el: dict) -> bool:
    """A click, Space or Return on this named control does nothing final."""
    names = element_names(el)
    return el.get("role") in NAMED_ROLES and bool(names) and not any(COMMITS.search(n) for n in names)


def _floor(el: dict) -> str:
    """Why the target itself always asks, or ""."""
    if is_text_input(el):
        return ""
    names = element_names(el)
    if el.get("role") not in NAMED_ROLES and any(len(n) > CONTAINER_NAME_MAX for n in names):
        return ""
    return SafetyGate.floor(Command("click", {}, ""), "", [el])


def _is_safe(cmd: Command, el: dict) -> bool:
    if cmd.verb == "type":
        return _types_safely(cmd, el)
    if cmd.verb in CLICK_VERBS:
        return is_text_input(el) or _presses_safely(el)
    if is_text_input(el):
        return "space" in cmd.args["keys"] or search_or_address_field(el)
    return _presses_safely(el)


def settle(gate: SafetyGate, cmd: Command, v: Verdict, el: dict | None) -> Verdict:
    """`v` again, now that the target is known. `el` None: not known."""
    if el is None or v.action == "deny" or not gate.confirmations:
        return v
    # Typing plain text into a button does nothing; a space in it presses it,
    # which the unknown-focus rule already asks about.
    floor = "" if cmd.verb == "type" else _floor(el)
    if floor:
        return Verdict("confirm", floor, v.risk, v.decision_ms, v.backend)
    if v.action == "confirm" and _settleable(gate, cmd, v) and _is_safe(cmd, el):
        return Verdict("allow", "the target is harmless", v.risk, v.decision_ms, v.backend)
    return v
