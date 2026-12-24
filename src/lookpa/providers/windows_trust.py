"""Windows side of "can anyone else replace this Codex CLI?".

POSIX trusts a file when root or the user owns it and nobody else may write
it. Windows has owners and ACLs instead of uids and mode bits, so the same
rule reads:

- the owner is this user, Administrators, SYSTEM or TrustedInstaller, and
- no other principal (Users, Everyone, Authenticated Users, another account,
  an app container, ...) holds an allow entry that lets it write, append,
  delete, change the ACL or take ownership.

`acl_issue` is the decision, a pure function over plain data so it is tested
on every OS. `read_security` asks Windows for the owner and DACL with
GetNamedSecurityInfoW (ctypes, no extra dependency). `npm_native` finds
the native exe an npm install ships behind its `.cmd` shim (Codex, Claude
Code), so LookPa starts it directly instead of going through cmd.exe
argument parsing and node.
"""

from __future__ import annotations

import os
import platform
import sys
from dataclasses import dataclass
from pathlib import Path

ADMINISTRATORS = "S-1-5-32-544"
SYSTEM = "S-1-5-18"
TRUSTED_INSTALLER = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
OWNER_RIGHTS = "S-1-3-4"  # stands for the owner, who must already be trusted
TRUSTED_OWNERS = frozenset({ADMINISTRATORS, SYSTEM, TRUSTED_INSTALLER})

# Rights that let a principal replace or re-permission a file or folder.
FILE_WRITE_DATA = 0x0002  # folders: add a file
FILE_APPEND_DATA = 0x0004  # folders: add a subfolder
FILE_DELETE_CHILD = 0x0040
DELETE = 0x0001_0000
WRITE_DAC = 0x0004_0000
WRITE_OWNER = 0x0008_0000
MAXIMUM_ALLOWED = 0x0200_0000
GENERIC_ALL = 0x1000_0000
GENERIC_WRITE = 0x4000_0000
WRITE_RIGHTS = (
    FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_DELETE_CHILD
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | MAXIMUM_ALLOWED
    | GENERIC_ALL
    | GENERIC_WRITE
)

INHERIT_ONLY_ACE = 0x08  # applies to children only, grants nothing on this object
# ACCESS_DENIED, ACCESS_DENIED_OBJECT, ACCESS_DENIED_CALLBACK, ACCESS_DENIED_CALLBACK_OBJECT:
# they only take rights away. Every other DACL entry type is treated as an allow.
DENY_TYPES = frozenset({0x01, 0x06, 0x0A, 0x0C})
_OBJECT_TYPES = frozenset({0x05, 0x06, 0x07, 0x08, 0x0B, 0x0C, 0x0F, 0x10})


@dataclass(frozen=True)
class Ace:
    type: int
    flags: int
    mask: int
    sid: str


@dataclass(frozen=True)
class Security:
    owner: str
    dacl: tuple[Ace, ...] | None  # None: a NULL DACL, which grants everyone everything


def acl_issue(sec: Security, user_sid: str, names: dict[str, str] | None = None) -> str | None:
    """Why someone other than this user, Administrators, SYSTEM or
    TrustedInstaller could replace the object, or None when nobody can."""
    names = names or {}
    trusted = TRUSTED_OWNERS | {user_sid}
    if sec.owner not in trusted:
        return f"owned by {names.get(sec.owner, sec.owner)}"
    if sec.dacl is None:
        return "has no access list (everyone may change it)"
    for ace in sec.dacl:
        if ace.type in DENY_TYPES or ace.flags & INHERIT_ONLY_ACE:
            continue
        if ace.sid in trusted or ace.sid == OWNER_RIGHTS:
            continue
        if ace.mask & WRITE_RIGHTS:
            return f"writable by {names.get(ace.sid, ace.sid)}"
    return None


# ------------------------------------------------------------ reading real ACLs
def available() -> bool:
    return sys.platform == "win32"


if available():  # pragma: no cover - exercised on Windows only
    import ctypes
    from ctypes import wintypes

    _advapi = ctypes.WinDLL("advapi32", use_last_error=True)
    _kernel = ctypes.WinDLL("kernel32", use_last_error=True)

    _advapi.GetNamedSecurityInfoW.argtypes = [
        wintypes.LPCWSTR,
        ctypes.c_int,
        wintypes.DWORD,
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
    ]
    _advapi.GetNamedSecurityInfoW.restype = wintypes.DWORD
    _advapi.GetAce.argtypes = [ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(ctypes.c_void_p)]
    _advapi.GetAce.restype = wintypes.BOOL
    _advapi.ConvertSidToStringSidW.argtypes = [ctypes.c_void_p, ctypes.POINTER(wintypes.LPWSTR)]
    _advapi.ConvertSidToStringSidW.restype = wintypes.BOOL
    _advapi.IsValidSid.argtypes = [ctypes.c_void_p]
    _advapi.IsValidSid.restype = wintypes.BOOL
    _advapi.OpenProcessToken.argtypes = [wintypes.HANDLE, wintypes.DWORD, ctypes.POINTER(wintypes.HANDLE)]
    _advapi.OpenProcessToken.restype = wintypes.BOOL
    _advapi.GetTokenInformation.argtypes = [
        wintypes.HANDLE,
        ctypes.c_int,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
    ]
    _advapi.GetTokenInformation.restype = wintypes.BOOL
    _advapi.LookupAccountSidW.argtypes = [
        wintypes.LPCWSTR,
        ctypes.c_void_p,
        wintypes.LPWSTR,
        ctypes.POINTER(wintypes.DWORD),
        wintypes.LPWSTR,
        ctypes.POINTER(wintypes.DWORD),
        ctypes.POINTER(ctypes.c_int),
    ]
    _advapi.LookupAccountSidW.restype = wintypes.BOOL
    _kernel.LocalFree.argtypes = [ctypes.c_void_p]
    _kernel.LocalFree.restype = ctypes.c_void_p
    _kernel.GetCurrentProcess.restype = wintypes.HANDLE
    _kernel.CloseHandle.argtypes = [wintypes.HANDLE]

    _SE_FILE_OBJECT = 1
    _OWNER_SECURITY_INFORMATION = 0x1
    _DACL_SECURITY_INFORMATION = 0x4
    _TOKEN_QUERY = 0x0008
    _TOKEN_USER = 1

    def _sid_str(psid: int) -> str:
        if not psid or not _advapi.IsValidSid(psid):
            raise OSError("invalid SID")
        out = wintypes.LPWSTR()
        if not _advapi.ConvertSidToStringSidW(psid, ctypes.byref(out)):
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            return out.value or ""
        finally:
            _kernel.LocalFree(ctypes.cast(out, ctypes.c_void_p))

    def _ace(ptr: int) -> Ace:
        ace_type = ctypes.c_ubyte.from_address(ptr).value
        flags = ctypes.c_ubyte.from_address(ptr + 1).value
        mask = ctypes.c_uint32.from_address(ptr + 4).value
        sid_at = ptr + 8
        if ace_type in _OBJECT_TYPES:  # Flags DWORD, then up to two GUIDs
            obj_flags = ctypes.c_uint32.from_address(ptr + 8).value
            sid_at = ptr + 12 + 16 * bin(obj_flags & 0x3).count("1")
        return Ace(ace_type, flags, mask, _sid_str(sid_at))

    def read_security(path: str | Path) -> Security:
        """Owner and DACL of a file or folder. Raises OSError when Windows
        cannot tell (the caller then trusts nothing)."""
        owner = ctypes.c_void_p()
        dacl = ctypes.c_void_p()
        sd = ctypes.c_void_p()
        err = _advapi.GetNamedSecurityInfoW(
            str(path),
            _SE_FILE_OBJECT,
            _OWNER_SECURITY_INFORMATION | _DACL_SECURITY_INFORMATION,
            ctypes.byref(owner),
            None,
            ctypes.byref(dacl),
            None,
            ctypes.byref(sd),
        )
        if err:
            raise ctypes.WinError(err)
        try:
            owner_sid = _sid_str(owner.value)
            if not dacl.value:
                return Security(owner_sid, None)
            count = ctypes.c_uint16.from_address(dacl.value + 4).value  # ACL.AceCount
            aces = []
            for i in range(count):
                p = ctypes.c_void_p()
                if not _advapi.GetAce(dacl, i, ctypes.byref(p)):
                    raise ctypes.WinError(ctypes.get_last_error())
                aces.append(_ace(p.value))
            return Security(owner_sid, tuple(aces))
        finally:
            _kernel.LocalFree(sd)

    _USER_SID: str | None = None

    def current_user_sid() -> str:
        global _USER_SID
        if _USER_SID:
            return _USER_SID
        token = wintypes.HANDLE()
        if not _advapi.OpenProcessToken(_kernel.GetCurrentProcess(), _TOKEN_QUERY, ctypes.byref(token)):
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            size = wintypes.DWORD()
            _advapi.GetTokenInformation(token, _TOKEN_USER, None, 0, ctypes.byref(size))
            buf = ctypes.create_string_buffer(size.value)
            if not _advapi.GetTokenInformation(token, _TOKEN_USER, buf, size, ctypes.byref(size)):
                raise ctypes.WinError(ctypes.get_last_error())
            psid = ctypes.c_void_p.from_buffer(buf).value  # TOKEN_USER.User.Sid
            _USER_SID = _sid_str(psid)
            return _USER_SID
        finally:
            _kernel.CloseHandle(token)

    def account_name(sid: str) -> str:
        """DOMAIN\\name for a SID string, or the SID itself (for messages only)."""
        psid = ctypes.c_void_p()
        if not ctypes.windll.advapi32.ConvertStringSidToSidW(sid, ctypes.byref(psid)):
            return sid
        try:
            name = ctypes.create_unicode_buffer(256)
            dom = ctypes.create_unicode_buffer(256)
            n, d, use = wintypes.DWORD(256), wintypes.DWORD(256), ctypes.c_int()
            if not _advapi.LookupAccountSidW(
                None, psid, name, ctypes.byref(n), dom, ctypes.byref(d), ctypes.byref(use)
            ):
                return sid
            return f"{dom.value}\\{name.value}" if dom.value else name.value
        finally:
            _kernel.LocalFree(psid)

else:

    def read_security(path: str | Path) -> Security:
        raise OSError("Windows ACLs are only readable on Windows")

    def current_user_sid() -> str:
        raise OSError("Windows ACLs are only readable on Windows")

    def account_name(sid: str) -> str:
        return sid


def path_issue(path: str | Path) -> str | None:
    """Why `path` is not safe from other principals, or None when it is.
    Anything Windows cannot answer counts as unsafe."""
    try:
        sec = read_security(path)
        user = current_user_sid()
    except OSError as exc:
        return f"its owner and access list could not be read ({exc})"
    issue = acl_issue(sec, user)
    if issue is None:
        return None
    sids = {sec.owner, *(a.sid for a in sec.dacl or ())}
    return acl_issue(sec, user, {s: account_name(s) for s in sids})


# ------------------------------------------------------------ the npm layout
def _arch() -> str:
    machine = platform.machine().lower()
    return "arm64" if machine in ("arm64", "aarch64") else "x64"


_TRIPLES = {"x64": "x86_64-pc-windows-msvc", "arm64": "aarch64-pc-windows-msvc"}


def _npm_exes(name: str, arch: str) -> list[tuple[str, ...]]:
    """Where an npm package keeps the native exe its `<name>.cmd` shim starts,
    relative to the npm prefix. Fixed paths only: the shim's text is never
    parsed, so an edited shim cannot point LookPa somewhere else."""
    if name == "codex":
        # bin/codex.js only locates and spawns this exe.
        triple, plat = _TRIPLES[arch], f"codex-win32-{arch}"
        tail = (triple, "bin", "codex.exe")
        pkg = ("node_modules", "@openai", "codex")
        return [
            (*pkg, "node_modules", "@openai", plat, "vendor", *tail),  # nested (npm today)
            ("node_modules", "@openai", plat, "vendor", *tail),  # hoisted
            (*pkg, "vendor", *tail),  # older single-package releases
        ]
    if name == "claude":
        # claude.cmd runs this exe itself (no node).
        return [("node_modules", "@anthropic-ai", "claude-code", "bin", "claude.exe")]
    return []


def npm_native(prefix: str | Path, name: str, arch: str | None = None) -> tuple[Path, list[Path]] | None:
    """For an npm prefix folder holding `<name>.cmd`, the native exe that shim
    would start, plus every folder from that exe up to the prefix (all of them
    must be safe: any one could be swapped). None when this is not a known npm
    install of `name` or its native binary is missing."""
    prefix = Path(prefix)
    if not (prefix / f"{name}.cmd").is_file():
        return None
    for rel in _npm_exes(name, arch or _arch()):
        exe = prefix.joinpath(*rel)
        if exe.is_file():
            chain = []
            folder = exe.parent
            while True:
                chain.append(folder)
                if folder == prefix or folder.parent == folder:
                    break
                folder = folder.parent
            return exe, chain
    return None


def npm_native_codex(prefix: str | Path, arch: str | None = None) -> tuple[Path, list[Path]] | None:
    return npm_native(prefix, "codex", arch)


def default_dirs(env: dict[str, str], home: Path) -> list[str]:
    """Where Codex, Claude Code and agy usually live on Windows, npm global
    prefix first. Every folder and file is still trust-checked."""
    appdata = env.get("APPDATA") or str(home / "AppData" / "Roaming")
    local = env.get("LOCALAPPDATA") or str(home / "AppData" / "Local")
    return [
        os.path.join(appdata, "npm"),
        str(home / ".local" / "bin"),  # Claude Code's native installer
        os.path.join(local, "agy", "bin"),  # Antigravity CLI's install script
        os.path.join(local, "Programs", "codex"),
        os.path.join(local, "Microsoft", "WinGet", "Links"),  # winget installs
        str(home / ".cargo" / "bin"),
    ]
