#!/usr/bin/env python3
"""Fail when a kernel function needs a large stack frame.

Usage: check-stack-frames.py <elf> [--limit BYTES] [--chain SYMBOL]... [--top N]

Reads `objdump -d` of an aarch64 ELF, adds up every way a function lowers the
stack pointer, and exits with status 1 if a frame is above its limit.
`--chain` prints the deepest path of direct calls from a symbol.
"""
import argparse
import re
import shutil
import subprocess
import sys

DEFAULT_LIMIT = 4096
PAGE_SHIFT = 12

# (name pattern, own limit in bytes, reason). Only for code that runs before the
# heap exists or must not allocate.
ALLOW = [
    (r"core::slice::sort::stable::driftsort_main", 4608,
     "core's stable sort keeps a 4 KiB scratch on the stack; the start menu"
     " needs stability"),
    (r"ed25519_dalek::verifying::VerifyingKey as .*Verifier.*::verify", 5120,
     "signature check inside a dependency, shallow below the package code"),
]

FUNCTION = re.compile(r"^[0-9a-f]+ <(.+)>:$")
INSTRUCTION = re.compile(r"^\s*[0-9a-f]+:\s+(\S+)\s*(.*)$")
TARGET = re.compile(r"^(?:0x)?[0-9a-f]+ <(.+)>$")
IMMEDIATE = re.compile(r"^#(-?(?:0x[0-9a-f]+|\d+))$")
WRITEBACK_PRE = re.compile(r"\[sp, #-(0x[0-9a-f]+|\d+)\]!")
WRITEBACK_POST = re.compile(r"\[sp\], #(0x[0-9a-f]+|\d+)")
UNKNOWN = None
# At opt-level "z" LLVM moves shared code, sometimes part of a prologue, into
# functions of this name: what they do to sp belongs to their caller.
OUTLINED = "OUTLINED_FUNCTION_"


class Function:
    """One function: the most its stack pointer drops and whom it calls."""

    def __init__(self, name):
        self.name = name
        self.depth = 0
        self.frame = 0
        self.has_unknown = False
        self.calls = []
        self.indirect_calls = 0
        self.constants = {}
        self.probe_targets = {}
        self.probing = False

    def lower(self, amount):
        if amount is UNKNOWN:
            self.has_unknown = True
            return
        self.depth += amount
        self.frame = max(self.frame, self.depth)

    def raise_(self, amount):
        self.depth = max(0, self.depth - (amount or 0))


def number(text):
    match = IMMEDIATE.match(text)
    return int(match[1], 0) if match else UNKNOWN


def amount_of(function, operands):
    """Bytes named by the last operands of an add or sub."""
    shift = 0
    if operands[-1].startswith("lsl #"):
        shift = int(operands[-1].split("#")[1], 0)
        operands = operands[:-1]
    value = number(operands[-1])
    if value is UNKNOWN:
        value = function.constants.get(operands[-1].replace("w", "x", 1))
    return UNKNOWN if value is UNKNOWN else value << shift


def track_constant(function, mnemonic, operands):
    """Follow `mov`/`movk` so that `sub sp, sp, x9` has a known size."""
    register = operands[0].replace("w", "x", 1)
    if mnemonic == "mov" and len(operands) == 2 and number(operands[1]) is not UNKNOWN:
        function.constants[register] = number(operands[1])
    elif mnemonic == "movk" and register in function.constants:
        shift = int(operands[2].split("#")[1], 0) if len(operands) > 2 else 0
        kept = function.constants[register] & ~(0xFFFF << shift)
        function.constants[register] = kept | (number(operands[1]) << shift)
    else:
        function.constants.pop(register, None)


def subtract(function, operands):
    destination, source = operands[0], operands[1]
    if source != "sp":
        return
    amount = amount_of(function, operands[2:])
    if destination == "sp":
        # The one page step inside a probe loop is already counted by its target.
        if not (function.probing and amount == 1 << PAGE_SHIFT):
            function.lower(amount)
    else:
        function.probe_targets[destination] = amount


def compare(function, operands):
    """`cmp sp, xN` closes a probe loop whose target was `sub xN, sp, ...`."""
    if operands[0] != "sp" or operands[1] not in function.probe_targets:
        return
    function.lower(function.probe_targets.pop(operands[1]))


def find_probe_loops(lines):
    """Indexes of the `sub sp, sp, #0x1, lsl #12` that belong to a loop."""
    steps = set()
    for index, (mnemonic, operands) in enumerate(lines):
        if mnemonic != "cmp" or not operands.startswith("sp, x"):
            continue
        for back in range(index - 1, max(index - 4, -1), -1):
            if lines[back] == ("sub", "sp, sp, #0x1, lsl #12"):
                steps.add(back)
                break
    return steps


def call(function, mnemonic, operands):
    if mnemonic in ("blr", "blraaz", "blrabz"):
        function.indirect_calls += 1
        return
    match = TARGET.match(operands)
    if not match:
        return
    callee = match[1]
    # A branch into another function is a tail call; `name+0x..` stays inside one.
    if "+0x" not in callee and callee != function.name:
        function.calls.append(callee)
    elif mnemonic == "bl":
        function.calls.append(callee.split("+0x")[0])


def step(function, mnemonic, text, outlined):
    operands = [part.strip() for part in text.split(", ")] if text else []
    if mnemonic in ("bl", "b") or mnemonic.startswith("blr"):
        call(function, mnemonic, text)
        target = TARGET.match(text)
        if target and target[1] in outlined:
            function.lower(outlined[target[1]])
        return
    pre, post = WRITEBACK_PRE.search(text), WRITEBACK_POST.search(text)
    if pre:
        function.lower(int(pre[1], 0))
    elif post:
        function.raise_(int(post[1], 0))
    elif mnemonic in ("sub", "subs") and len(operands) >= 3:
        subtract(function, operands)
    elif mnemonic == "add" and operands[:2] == ["sp", "sp"]:
        function.raise_(amount_of(function, operands[2:]))
    elif mnemonic == "cmp" and len(operands) == 2:
        compare(function, operands)
    if operands and re.match(r"^[wx]\d+$", operands[0]):
        track_constant(function, mnemonic, operands)


def parse_function(name, lines, outlined):
    function = Function(name)
    probe_steps = find_probe_loops(lines)
    for index, (mnemonic, text) in enumerate(lines):
        function.probing = index in probe_steps
        step(function, mnemonic, text, outlined)
    return function


def parse(disassembly):
    """Map of function name to Function from `objdump -d --no-show-raw-insn`."""
    bodies, current = {}, None
    for line in disassembly.splitlines():
        header = FUNCTION.match(line)
        if header:
            current = bodies.setdefault(header[1], [])
            continue
        instruction = INSTRUCTION.match(line.split("//")[0].rstrip())
        if instruction and current is not None:
            current.append((instruction[1], instruction[2].strip()))
    outlined = {name: parse_function(name, body, {}).depth
                for name, body in bodies.items() if name.startswith(OUTLINED)}
    functions = {name: parse_function(name, body, outlined)
                 for name, body in bodies.items()}
    for name in outlined:
        functions[name].frame = 0
    return functions


def limit_for(name, limit, allow):
    for pattern, own_limit, _reason in allow:
        if re.search(pattern, name):
            return own_limit
    return limit


def too_large(functions, limit, allow=None):
    """Functions above their limit, largest first. Unknown sizes count too."""
    allow = ALLOW if allow is None else allow
    found = [f for f in functions.values()
             if f.has_unknown or f.frame > limit_for(f.name, limit, allow)]
    return sorted(found, key=lambda f: (-f.frame, f.name))


def deepest_chain(functions, root):
    """(bytes, path, recursive names) of the deepest direct-call path."""
    memo, active, recursive = {}, set(), set()

    def visit(name):
        if name in memo:
            return memo[name]
        function = functions[name]
        active.add(name)
        best = (0, [])
        for callee in dict.fromkeys(function.calls):
            if callee in active:
                recursive.add(callee)
            elif callee in functions:
                best = max(best, visit(callee), key=lambda found: found[0])
        active.discard(name)
        memo[name] = (function.frame + best[0], [name] + best[1])
        return memo[name]

    total, path = visit(root)
    return total, path, sorted(recursive)


def find_symbol(functions, symbol):
    """The function named `symbol`, or whose path ends with it."""
    if symbol in functions:
        return symbol
    suffix = re.compile(r"(^|::)" + re.escape(symbol) + r"(::h[0-9a-f]{16})?$")
    return next((name for name in functions if suffix.search(name)), None)


def print_chain(functions, symbol):
    name = find_symbol(functions, symbol)
    if name is None:
        print(f"chain {symbol}: no such symbol")
        return False
    sys.setrecursionlimit(len(functions) + 1000)
    total, path, recursive = deepest_chain(functions, name)
    print(f"chain {symbol}: {total} bytes, {len(path)} functions, direct calls only")
    for entry in path:
        print(f"  {functions[entry].frame:>7}  {entry}")
    if recursive:
        print(f"  recursion (counted once): {', '.join(recursive[:8])}"
              f" ({len(recursive)} in all)")
    return True


def disassemble(elf):
    objdump = shutil.which("aarch64-linux-gnu-objdump") or "objdump"
    command = [objdump, "-d", "-C", "--no-show-raw-insn", elf]
    return subprocess.run(command, capture_output=True, text=True, check=True).stdout


def arguments(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("elf")
    parser.add_argument("--limit", type=int, default=DEFAULT_LIMIT)
    parser.add_argument("--chain", action="append", default=[], metavar="SYMBOL")
    parser.add_argument("--top", type=int, default=5, help="largest frames to list")
    return parser.parse_args(argv)


def main(argv=None):
    options = arguments(argv)
    functions = parse(disassemble(options.elf))
    if not functions:
        sys.stderr.write(f"no functions found in {options.elf}\n")
        return 2
    found = too_large(functions, options.limit)
    ranked = sorted(functions.values(), key=lambda f: -f.frame)
    print(f"{options.elf}: {len(functions)} functions, {len(found)} above "
          f"their limit (default {options.limit} bytes)")
    for function in found:
        size = "unknown" if function.has_unknown else function.frame
        print(f"  TOO LARGE {size:>7}  {function.name}")
    print("largest frames:")
    for function in ranked[:options.top]:
        print(f"  {function.frame:>7}  {function.name}")
    known = [print_chain(functions, symbol) for symbol in options.chain]
    return 1 if found or not all(known) else 0


if __name__ == "__main__":
    sys.exit(main())
