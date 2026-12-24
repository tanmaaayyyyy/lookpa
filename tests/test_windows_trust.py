"""Windows trust for the `chatgpt:` provider's Codex CLI.

The ACL decision is a pure function, tested here on every OS with made-up
owners and access lists. Finding Codex in an npm layout is tested with fake
folders and a fake ACL reader, so it also runs everywhere. One test reads
real ACLs and runs on Windows only.
"""

import os
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

from lookpa.providers import chatgpt
from lookpa.providers import windows_trust as wt
from lookpa.providers.windows_trust import Ace, Security

_real_path_issue = wt.path_issue  # the windows fixture swaps it for a fake

USER = "S-1-5-21-1-2-3-1001"
OTHER_USER = "S-1-5-21-1-2-3-1002"
USERS = "S-1-5-32-545"
EVERYONE = "S-1-1-0"
AUTH_USERS = "S-1-5-11"
APP_CONTAINER = "S-1-15-3-1-2-3"
CREATOR_OWNER = "S-1-3-0"
FULL = 0x001F01FF
READ_EXECUTE = 0x001200A9
MODIFY = 0x001301BF
ALLOW, DENY = 0x00, 0x01
INHERIT_ONLY = 0x08 | 0x01 | 0x02  # inherit-only, object + container inherit


def ace(sid, mask=FULL, kind=ALLOW, flags=0):
    return Ace(kind, flags, mask, sid)


def standard(owner=USER, *extra):
    """What a folder under the user's profile normally has."""
    return Security(owner, (ace(wt.SYSTEM), ace(wt.ADMINISTRATORS), ace(USER), *extra))


# ------------------------------------------------------------------ the decision
@pytest.mark.parametrize("owner", [USER, wt.ADMINISTRATORS, wt.SYSTEM, wt.TRUSTED_INSTALLER])
def test_trusted_owners_with_a_private_acl_pass(owner):
    assert wt.acl_issue(standard(owner), USER) is None


@pytest.mark.parametrize("owner", [OTHER_USER, USERS, EVERYONE, AUTH_USERS])
def test_any_other_owner_is_refused(owner):
    assert wt.acl_issue(standard(owner), USER) == f"owned by {owner}"


def test_owner_name_is_shown_when_known():
    issue = wt.acl_issue(standard(OTHER_USER), USER, {OTHER_USER: "PC\\mallory"})
    assert issue == "owned by PC\\mallory"


@pytest.mark.parametrize("sid", [USERS, EVERYONE, AUTH_USERS, OTHER_USER, APP_CONTAINER])
@pytest.mark.parametrize(
    "mask",
    [
        FULL,
        MODIFY,
        wt.FILE_WRITE_DATA,
        wt.FILE_APPEND_DATA,
        wt.FILE_DELETE_CHILD,
        wt.DELETE,
        wt.WRITE_DAC,
        wt.WRITE_OWNER,
        wt.GENERIC_WRITE,
        wt.GENERIC_ALL,
        wt.MAXIMUM_ALLOWED,
    ],
)
def test_write_rights_for_anyone_else_are_refused(sid, mask):
    issue = wt.acl_issue(standard(USER, ace(sid, mask)), USER)
    assert issue == f"writable by {sid}"


@pytest.mark.parametrize("sid", [USERS, EVERYONE, AUTH_USERS, OTHER_USER, APP_CONTAINER])
def test_read_and_execute_for_others_is_fine(sid):
    assert wt.acl_issue(standard(USER, ace(sid, READ_EXECUTE)), USER) is None


def test_deny_entries_and_inherit_only_entries_grant_nothing_here():
    sec = standard(
        USER,
        ace(EVERYONE, FULL, kind=DENY),
        ace(USERS, FULL, flags=INHERIT_ONLY),  # only for files created later
        ace(CREATOR_OWNER, FULL, flags=INHERIT_ONLY),
    )
    assert wt.acl_issue(sec, USER) is None


def test_object_and_callback_allow_entries_count_as_allows():
    for kind in (0x05, 0x09, 0x0B, 0x11):  # object, callback, callback object, unknown
        assert wt.acl_issue(standard(USER, Ace(kind, 0, MODIFY, USERS)), USER) == f"writable by {USERS}"


def test_null_dacl_lets_everyone_in():
    assert "no access list" in wt.acl_issue(Security(USER, None), USER)


def test_empty_dacl_lets_nobody_in():
    assert wt.acl_issue(Security(USER, ()), USER) is None


def test_owner_rights_entry_is_the_trusted_owner():
    assert wt.acl_issue(standard(USER, ace(wt.OWNER_RIGHTS, FULL)), USER) is None


def test_another_users_sid_is_not_this_user():
    # The same ACL that passes for USER fails for someone else running LookPa.
    assert wt.acl_issue(standard(USER), OTHER_USER) == f"owned by {USER}"


# ------------------------------------------------------------------ the npm layout
def make_npm(prefix: Path, layout: str = "nested", arch: str = "x64") -> Path:
    prefix.mkdir(parents=True, exist_ok=True)
    (prefix / "codex.cmd").write_text("@ECHO off\r\n", encoding="utf-8")
    (prefix / "codex.ps1").write_text("", encoding="utf-8")
    pkg = prefix / "node_modules" / "@openai" / "codex"
    (pkg / "bin").mkdir(parents=True)
    (pkg / "bin" / "codex.js").write_text("// shim\n", encoding="utf-8")
    vendor = {
        "nested": pkg / "node_modules" / "@openai" / f"codex-win32-{arch}" / "vendor",
        "hoisted": prefix / "node_modules" / "@openai" / f"codex-win32-{arch}" / "vendor",
        "legacy": pkg / "vendor",
    }[layout]
    triple = wt._TRIPLES[arch]
    exe = vendor / triple / "bin" / "codex.exe"
    exe.parent.mkdir(parents=True)
    exe.write_bytes(b"MZ")
    exe.chmod(0o755)
    return exe


@pytest.mark.parametrize("layout", ["nested", "hoisted", "legacy"])
@pytest.mark.parametrize("arch", ["x64", "arm64"])
def test_npm_native_codex_finds_the_exe_and_its_folders(tmp_path, layout, arch):
    prefix = tmp_path / "npm"
    exe = make_npm(prefix, layout, arch)
    found, chain = wt.npm_native_codex(prefix, arch)
    assert found == exe
    assert chain[0] == exe.parent and chain[-1] == prefix
    assert all(chain[i].parent == chain[i + 1] for i in range(len(chain) - 1))


def test_npm_native_codex_needs_the_shim_and_the_native_binary(tmp_path):
    assert wt.npm_native_codex(tmp_path / "nothing", "x64") is None
    prefix = tmp_path / "npm"
    exe = make_npm(prefix)
    assert wt.npm_native_codex(prefix, "arm64") is None  # other architecture only
    exe.unlink()
    assert wt.npm_native_codex(prefix, "x64") is None  # codex.js alone cannot run either
    make_npm(tmp_path / "npm2")
    (tmp_path / "npm2" / "codex.cmd").unlink()
    assert wt.npm_native_codex(tmp_path / "npm2", "x64") is None


def test_default_dirs_put_the_npm_prefix_first(tmp_path):
    dirs = wt.default_dirs({"APPDATA": str(tmp_path / "Roaming")}, tmp_path)
    assert dirs[0] == os.path.join(str(tmp_path / "Roaming"), "npm")
    assert wt.default_dirs({}, tmp_path)[0] == os.path.join(str(tmp_path / "AppData" / "Roaming"), "npm")


# ------------------------------------------------- find_codex as Windows does it
@pytest.fixture
def windows(monkeypatch, tmp_path):
    """chatgpt.py in its Windows branch, with a fake ACL reader: every path is
    safe unless listed in `bad` (path -> reason)."""
    bad: dict[str, str] = {}
    monkeypatch.setattr(chatgpt, "_IS_WINDOWS", True)
    monkeypatch.setattr(wt, "available", lambda: True)
    monkeypatch.setattr(wt, "path_issue", lambda p: bad.get(os.path.normcase(str(p))))
    monkeypatch.setattr(chatgpt, "_candidate_dirs", lambda home: wt.default_dirs({}, home))
    if not hasattr(os, "getuid"):
        monkeypatch.setattr(os, "getuid", lambda: 0, raising=False)  # unused on this branch
    return SimpleNamespace(bad=lambda p, why="writable by S-1-5-32-545": bad.__setitem__(os.path.normcase(str(p)), why))


def test_find_codex_picks_the_native_exe_from_the_npm_prefix(tmp_path, windows):
    home = tmp_path / "home"
    exe = make_npm(home / "AppData" / "Roaming" / "npm", arch=wt._arch())
    assert chatgpt.find_codex(None, env={"PATH": ""}, home=home) == str(exe)
    # The same install reached through PATH (a custom npm prefix).
    assert chatgpt.find_codex(
        None, env={"PATH": str(home / "AppData" / "Roaming" / "npm")}, home=tmp_path / "x"
    ) == str(exe)


def test_explicit_codex_cmd_means_its_native_exe(tmp_path, windows):
    prefix = tmp_path / "npm"
    exe = make_npm(prefix, arch=wt._arch())
    cfg = SimpleNamespace(codex_bin=str(prefix / "codex.cmd"))
    assert chatgpt.find_codex(cfg, env={}, home=tmp_path / "x") == str(exe)
    assert chatgpt.find_codex(SimpleNamespace(codex_bin=str(exe)), env={}, home=tmp_path / "x") == str(exe)
    # Shims and scripts are never started themselves.
    for name in ("codex.ps1", "other.cmd"):
        (prefix / name).write_text("", encoding="utf-8")
        assert chatgpt.find_codex(SimpleNamespace(codex_bin=str(prefix / name)), env={}, home=tmp_path / "x") is None
    assert chatgpt.trusted_executable(prefix / "codex.cmd") is None
    assert chatgpt.find_codex(SimpleNamespace(codex_bin="codex.cmd"), env={}, home=tmp_path / "x") is None


def test_a_plain_codex_exe_in_a_folder_is_found(tmp_path, windows):
    exe = tmp_path / "tools" / "codex.exe"
    exe.parent.mkdir()
    exe.write_bytes(b"MZ")
    exe.chmod(0o755)
    assert chatgpt.find_codex(None, env={"PATH": str(exe.parent)}, home=tmp_path / "x") == str(exe)


@pytest.mark.parametrize("which", ["exe", "bin", "vendor", "package", "node_modules", "prefix"])
def test_any_folder_others_can_write_between_exe_and_prefix_is_refused(tmp_path, windows, which):
    prefix = tmp_path / "npm"
    exe = make_npm(prefix, arch=wt._arch())
    target = {
        "exe": exe,
        "bin": exe.parent,
        "vendor": exe.parent.parent.parent,
        "package": prefix / "node_modules" / "@openai" / "codex",
        "node_modules": prefix / "node_modules",
        "prefix": prefix,
    }[which]
    windows.bad(target)
    assert chatgpt.find_codex(None, env={"PATH": str(prefix)}, home=tmp_path / "x") is None
    assert chatgpt.find_codex(SimpleNamespace(codex_bin=str(prefix / "codex.cmd")), env={}, home=tmp_path / "x") is None


def test_an_unsafe_shim_is_refused_even_with_a_safe_exe(tmp_path, windows):
    prefix = tmp_path / "npm"
    make_npm(prefix, arch=wt._arch())
    windows.bad(prefix / "codex.cmd")
    assert chatgpt.find_codex(SimpleNamespace(codex_bin=str(prefix / "codex.cmd")), env={}, home=tmp_path / "x") is None


def test_an_unreadable_acl_trusts_nothing(tmp_path, monkeypatch, windows):
    def unreadable(_path):
        raise OSError("access denied")

    monkeypatch.setattr(wt, "read_security", unreadable)
    monkeypatch.setattr(wt, "current_user_sid", lambda: USER)
    monkeypatch.setattr(wt, "path_issue", _real_path_issue)
    assert "could not be read" in wt.path_issue(tmp_path)
    prefix = tmp_path / "npm"
    make_npm(prefix, arch=wt._arch())
    assert chatgpt.find_codex(None, env={"PATH": str(prefix)}, home=tmp_path / "x") is None


def test_path_issue_names_the_principal(monkeypatch, tmp_path):
    monkeypatch.setattr(wt, "read_security", lambda p: standard(USER, ace(USERS, MODIFY)))
    monkeypatch.setattr(wt, "current_user_sid", lambda: USER)
    monkeypatch.setattr(wt, "account_name", lambda sid: {USERS: "BUILTIN\\Users"}.get(sid, sid))
    assert wt.path_issue(tmp_path) == "writable by BUILTIN\\Users"


def test_windows_child_env_keeps_the_profile_and_drops_keys(windows):
    env = {
        "USERPROFILE": r"C:\Users\runneradmin",
        "AppData": r"C:\Users\runneradmin\AppData\Roaming",
        "LOCALAPPDATA": r"C:\Users\runneradmin\AppData\Local",
        "SystemRoot": r"C:\Windows",
        "PATHEXT": ".COM;.EXE",
        "TEMP": r"C:\Temp",
        "HTTPS_PROXY": "http://proxy:8080",
        "CODEX_HOME": r"C:\Users\runneradmin\.codex",
        "OPENAI_API_KEY": "sk-secret",
        "ANTHROPIC_API_KEY": "sk-ant",
        "GEMINI_API_KEY": "g",
        "AWS_SECRET_ACCESS_KEY": "a",
        "PATH": r"C:\evil;C:\Windows\System32",
    }
    out = chatgpt.child_env(r"C:\tools\codex.exe", env)
    for k in ("USERPROFILE", "AppData", "LOCALAPPDATA", "SystemRoot", "PATHEXT", "TEMP", "HTTPS_PROXY", "CODEX_HOME"):
        assert out[k] == env[k]
    assert not any("KEY" in k.upper() for k in out)
    assert "sk-" not in repr(out)
    assert r"C:\evil" not in out["PATH"]


@pytest.mark.skipif(sys.platform != "win32", reason="reads real Windows ACLs")
def test_real_acls_on_this_machine(tmp_path):
    assert wt.path_issue(tmp_path) is None  # a fresh folder under the user's temp
    system32 = Path(os.environ.get("SystemRoot", r"C:\Windows")) / "System32"
    assert wt.path_issue(system32) is None  # TrustedInstaller-owned, Users read-only
    sec = wt.read_security(system32)
    assert sec.owner == wt.TRUSTED_INSTALLER
    assert wt.current_user_sid().startswith("S-1-5-")
    assert "could not be read" in wt.path_issue(tmp_path / "missing")


# ------------------------------------------- other agent CLIs ("Signed in on this computer")
def make_claude_npm(prefix: Path) -> Path:
    prefix.mkdir(parents=True, exist_ok=True)
    (prefix / "claude.cmd").write_text("@ECHO off\r\n", encoding="utf-8")
    exe = prefix / "node_modules" / "@anthropic-ai" / "claude-code" / "bin" / "claude.exe"
    exe.parent.mkdir(parents=True)
    exe.write_bytes(b"MZ")
    exe.chmod(0o755)
    return exe


def make_exe(path: Path) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"MZ")
    path.chmod(0o755)
    return path


def cli(cli_id: str):
    from lookpa import accounts

    return next(c for c in accounts.CLIS if c.id == cli_id)


def test_claude_npm_install_means_its_native_exe(tmp_path, windows):
    from lookpa import accounts

    home = tmp_path / "home"
    exe = make_claude_npm(home / "AppData" / "Roaming" / "npm")
    assert accounts.find(cli("claude"), env={"PATH": ""}, home=home) == str(exe)
    chain = wt.npm_native(home / "AppData" / "Roaming" / "npm", "claude")[1]
    assert (
        chain[-1] == home / "AppData" / "Roaming" / "npm" and len(chain) == 5
    )  # bin, claude-code, @anthropic-ai, node_modules, prefix


def test_claude_native_installer_and_agy_install_script_are_found(tmp_path, windows):
    from lookpa import accounts

    home = tmp_path / "home"
    claude = make_exe(home / ".local" / "bin" / "claude.exe")
    agy = make_exe(home / "AppData" / "Local" / "agy" / "bin" / "agy.exe")
    assert accounts.find(cli("claude"), env={"PATH": ""}, home=home) == str(claude)
    assert accounts.find(cli("antigravity"), env={"PATH": ""}, home=home) == str(agy)


def test_winget_and_path_installs_are_found(tmp_path, windows):
    from lookpa import accounts

    home = tmp_path / "home"
    agy = make_exe(home / "AppData" / "Local" / "Microsoft" / "WinGet" / "Links" / "agy.exe")
    assert accounts.find(cli("antigravity"), env={"PATH": ""}, home=home) == str(agy)
    other = make_exe(tmp_path / "choco" / "bin" / "agy.exe")
    assert accounts.find(cli("antigravity"), env={"PATH": str(other.parent)}, home=tmp_path / "x") == str(other)


def test_shims_and_editor_launchers_are_never_run(tmp_path, windows):
    """Only a native exe counts. A `.cmd` with no known native exe behind it
    (agy has no npm layout; the Antigravity editor ships `antigravity.cmd`) is
    not found, and neither is a bare script name."""
    from lookpa import accounts

    folder = tmp_path / "bin"
    folder.mkdir()
    for name in ("agy.cmd", "agy.ps1", "agy", "antigravity.cmd", "claude.cmd", "claude.ps1", "claude"):
        (folder / name).write_text("@echo off\r\n", encoding="utf-8")
    env = {"PATH": str(folder)}
    assert accounts.find(cli("antigravity"), env=env, home=tmp_path / "x") is None
    assert accounts.find(cli("claude"), env=env, home=tmp_path / "x") is None  # no node_modules behind it


@pytest.mark.parametrize("which", ["exe", "bin", "package", "prefix"])
def test_claude_npm_chain_others_can_write_is_refused(tmp_path, windows, which):
    from lookpa import accounts

    prefix = tmp_path / "npm"
    exe = make_claude_npm(prefix)
    windows.bad({"exe": exe, "bin": exe.parent, "package": exe.parent.parent, "prefix": prefix}[which])
    assert accounts.find(cli("claude"), env={"PATH": str(prefix)}, home=tmp_path / "x") is None


def test_an_unsafe_agy_folder_is_skipped_for_a_safe_one_later(tmp_path, windows):
    from lookpa import accounts

    home = tmp_path / "home"
    planted = make_exe(home / ".local" / "bin" / "agy.exe")  # searched first, but others can write it
    windows.bad(planted.parent)
    real = make_exe(home / "AppData" / "Local" / "agy" / "bin" / "agy.exe")
    assert accounts.find(cli("antigravity"), env={"PATH": ""}, home=home) == str(real)
