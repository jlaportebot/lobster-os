#!/usr/bin/env python3
"""Generate src/abi/nr.rs from Linux arm64 asm-generic/unistd.h."""

from __future__ import annotations

import pathlib
import re
import sys

UNISTD_DEFAULT = pathlib.Path("/usr/include/asm-generic/unistd.h")
OUT_DEFAULT = pathlib.Path("src/abi/nr.rs")
LOBSTER_SYSCALL_BASE = 0x1000

DEFINE_RE = re.compile(r"^#define\s+(__NR(?:3264)?_[A-Za-z0-9_]+)\s+([A-Za-z0-9_]+)\s*$")
# Skip legacy 32-bit compatibility aliases on 64-bit arm64.
SKIP_NAMES = frozenset({
    "syscalls",
    "arch_specific_syscall",
    "fcntl64",
    "statfs64",
    "fstatfs64",
    "truncate64",
    "ftruncate64",
    "llseek",
    "sendfile64",
    "fstatat64",
    "fstat64",
    "mmap2",
    "fadvise64_64",
    "stat64",
    "lstat64",
    "stat",
    "lstat",
})


def parse_unistd(path: pathlib.Path) -> tuple[dict[str, int], int]:
    """Parse __NR_* and __NR3264_* definitions from asm-generic/unistd.h."""
    raw: dict[str, str] = {}
    max_nr = 0
    for line in path.read_text(encoding="utf-8").splitlines():
        match = DEFINE_RE.match(line.strip())
        if not match:
            continue
        macro, value = match.group(1), match.group(2)
        if macro == "__NR_syscalls" and value.isdigit():
            max_nr = int(value)
            continue
        raw[macro] = value
    resolved = resolve_macros(raw)
    if max_nr == 0 and resolved:
        max_nr = max(resolved.values()) + 1
    return resolved, max_nr


def resolve_macros(raw: dict[str, str]) -> dict[str, int]:
    """Resolve direct numeric and aliased __NR_* macros."""
    resolved: dict[str, int] = {}
    for macro, value in raw.items():
        if value.isdigit():
            resolved[macro] = int(value)
    for macro, value in raw.items():
        if macro in resolved or value not in resolved:
            continue
        resolved[macro] = resolved[value]
    return resolved


def collect_syscalls(resolved: dict[str, int]) -> list[tuple[str, int]]:
    """Return sorted unique (name, number) pairs for arm64."""
    by_name: dict[str, int] = {}
    for macro, nr in resolved.items():
        if not macro.startswith("__NR_"):
            continue
        name = macro.removeprefix("__NR_")
        if name in SKIP_NAMES:
            continue
        by_name[name] = nr
    return sorted(by_name.items(), key=lambda item: (item[1], item[0]))


def render_rust(syscalls: list[tuple[str, int]], max_nr: int) -> str:
    """Render the complete src/abi/nr.rs source file."""
    lines = [
        "//! Linux arm64 system call numbers.",
        "//!",
        "//! Generated from `/usr/include/asm-generic/unistd.h` by",
        "//! `tools/gen-syscall-nr.py`. Do not edit by hand.",
        "",
        "/// Exclusive upper bound on Linux arm64 syscall numbers.",
        f"pub const MAX_SYSCALL_NR: usize = {max_nr};",
        "",
        "/// Base syscall number for LobsterOS native extensions.",
        f"pub const LOBSTER_SYSCALL_BASE: usize = 0x{LOBSTER_SYSCALL_BASE:x};",
        "",
    ]
    seen_const: set[str] = set()
    for name, nr in syscalls:
        const_name = f"SYS_{name.upper()}"
        if const_name in seen_const:
            continue
        seen_const.add(const_name)
        lines.append(f"pub const {const_name}: usize = {nr};")
    lines.extend(["", "/// Return the Linux arm64 name for `nr`, if known.", "#[must_use]"])
    lines.append("pub fn syscall_name(nr: usize) -> &'static str {")
    lines.append("    match nr {")
    seen_nr: set[int] = set()
    for name, nr in syscalls:
        if nr in seen_nr:
            continue
        seen_nr.add(nr)
        lines.append(f'        {nr} => "{name}",')
    lines.append('        _ => "unknown",')
    lines.append("    }")
    lines.append("}")
    lines.append("")
    return "\n".join(lines)


def main(argv: list[str]) -> int:
    unistd = pathlib.Path(argv[1]) if len(argv) > 1 else UNISTD_DEFAULT
    out = pathlib.Path(argv[2]) if len(argv) > 2 else OUT_DEFAULT
    if not unistd.is_file():
        print(f"error: missing header {unistd}", file=sys.stderr)
        return 1
    resolved, max_nr = parse_unistd(unistd)
    syscalls = collect_syscalls(resolved)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(render_rust(syscalls, max_nr), encoding="utf-8")
    print(f"generated {out} with {len(syscalls)} syscalls (MAX_SYSCALL_NR={max_nr})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
