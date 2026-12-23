#!/usr/bin/env python3
"""Verify the wallpaper module constraints for W-Y1.

Checks src/wm/wallpaper/ for:
  * no f32 anywhere
  * no 1920-pixel cap
  * no unwrap()/expect() outside #[cfg(test)]
  * no function longer than 40 lines outside #[cfg(test)]
  * no debug prints, TODO/FIXME, or commented-out code

Exit non-zero if any violation is found.
"""
import re
import sys

FILES = [
    "src/wm/wallpaper/mod.rs",
    "src/wm/wallpaper/gradient.rs",
    "src/wm/wallpaper/scale.rs",
]


def check_file(path):
    problems = []
    with open(path) as f:
        lines = f.read().split("\n")
    in_test = False
    i = 0
    while i < len(lines):
        line = lines[i]
        stripped = line.strip()
        if re.match(r"\s*#\[cfg\(test\)\]", line):
            in_test = True
        if stripped == "}" and in_test:
            # crude test-block exit: next non-test fn resets
            pass
        # f32 / 1920 cap (skip comment lines)
        if not stripped.startswith("//") and not stripped.startswith("///") and not stripped.startswith("//!"):
            if "f32" in line:
                problems.append(f"{path}:{i + 1}: f32 used: {stripped}")
            if "1920" in line:
                problems.append(f"{path}:{i + 1}: 1920-pixel cap: {stripped}")
        # unwrap/expect outside tests
        if not in_test and (".unwrap()" in line or ".expect(" in line):
            problems.append(f"{path}:{i + 1}: unwrap/expect outside test: {stripped}")
        # debug prints / TODO / FIXME / commented-out code
        if "println!" in line and "debug" in line.lower():
            problems.append(f"{path}:{i + 1}: debug print: {stripped}")
        if "TODO" in stripped or "FIXME" in stripped:
            problems.append(f"{path}:{i + 1}: TODO/FIXME: {stripped}")
        if stripped.startswith("//") and ("fn " in stripped or "impl " in stripped):
            problems.append(f"{path}:{i + 1}: commented-out code: {stripped}")
        # function length (non-test)
        m = re.match(
            r"\s*(pub(\s*\([a-z]+\))?\s+)?(const\s+)?(unsafe\s+)?fn\s+(\w+)", line
        )
        if m and not in_test:
            depth, started, j = 0, False, i
            while j < len(lines):
                depth += lines[j].count("{") - lines[j].count("}")
                if "{" in lines[j]:
                    started = True
                if started and depth <= 0:
                    break
                if not started and lines[j].rstrip().endswith(";"):
                    break
                j += 1
            if started:
                n = j - i + 1
                if n > 40:
                    problems.append(f"{path}:{i + 1}: {m.group(5)} is {n} lines (>40)")
                i = j
        i += 1
    return problems


def main():
    problems = []
    for path in FILES:
        try:
            problems.extend(check_file(path))
        except FileNotFoundError:
            problems.append(f"{path}: not found")
    if problems:
        print("W-Y1 wallpaper verification FAILED:")
        for p in problems:
            print("  " + p)
        return 1
    print("W-Y1 wallpaper verification PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
