#!/usr/bin/env python3
"""Compare Linux arm64 ABI oracle output between host Linux and guest LobsterOS."""

from __future__ import annotations

import pathlib
import subprocess
import sys


def compare_outputs(host_text: str, guest_text: str) -> list[str]:
    """Return human-readable diffs between host and guest oracle outputs."""
    host_lines = [line.strip() for line in host_text.splitlines() if line.strip()]
    guest_lines = [line.strip() for line in guest_text.splitlines() if line.strip()]
    diffs: list[str] = []
    max_len = max(len(host_lines), len(guest_lines))
    for idx in range(max_len):
        h = host_lines[idx] if idx < len(host_lines) else "<missing>"
        g = guest_lines[idx] if idx < len(guest_lines) else "<missing>"
        if h != g:
            diffs.append(f"line {idx + 1}: host={h!r} guest={g!r}")
    return diffs


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print("usage: run_oracle.py <host-binary> [guest-output-file]", file=sys.stderr)
        return 2
    binary = pathlib.Path(argv[1])
    proc = subprocess.run([str(binary)], capture_output=True, text=True, check=True)
    host_out = proc.stdout
    if len(argv) == 2:
        sys.stdout.write(host_out)
        return 0
    guest_out = pathlib.Path(argv[2]).read_text(encoding="utf-8")
    diffs = compare_outputs(host_out, guest_out)
    if diffs:
        for diff in diffs:
            print(f"DIFF: {diff}")
        return 1
    print(f"OK: {len(host_out.splitlines())} lines matched")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
