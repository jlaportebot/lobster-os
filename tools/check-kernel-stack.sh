#!/usr/bin/env bash
# check-kernel-stack.sh <name>: check the stack frames of the release ELF that was
# just built and keep a copy with symbols as build/symbols/<name>.elf (the
# kernel8.elf next to the image is stripped).
set -euo pipefail
REPO="$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)"
ELF="$REPO/target/aarch64-unknown-none/release/lobster-os"
ENTRY_POINTS=(kernel_main handle_sync_exception handle_sync_exception_el0 handle_irq
    handle_irq_el0 handle_fiq handle_serror handle_bad_stack)

mkdir -p "$REPO/build/symbols"
cp "$ELF" "$REPO/build/symbols/${1:?name}.elf"
chains=()
for symbol in "${ENTRY_POINTS[@]}"; do chains+=(--chain "$symbol"); done
python3 "$REPO/tools/check-stack-frames.py" "$ELF" "${chains[@]}"
