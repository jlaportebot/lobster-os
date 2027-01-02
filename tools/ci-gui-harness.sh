#!/usr/bin/env bash
#
# ci-gui-harness.sh - build the kernel, provision lobster-qemu, run the GUI test harness
#
# Usage:
#   ci-gui-harness.sh --emulator <emulator checkout> --out <dir>
#       [--platform linux-aarch64|linux-x86_64]
#       [--qemu <path to qemu-system-aarch64>]
#
# Steps:
#   1. print the kernel, emulator and pinned QEMU (tools/qemu.pin) commits
#   2. unless --qemu: download the pinned QEMU archive for --platform plus
#      SHA256SUMS and VERSIONS.json from jlaportebot/lobster-qemu, verify the
#      checksums and platform commit, and extract into <out>/qemu
#   3. build the QEMU-feature kernel (build/kernel8.img)
#   4. build the ext2 base disk with the emulator's mkbase.py into <out>/base.img
#   5. run tools/gui_test_vm.py with LOBSTER_KERNEL/QEMU/BASE_DISK/DTB/
#      LOBSTERVM_HOME/LOBSTERVM_RUNTIME/TMPDIR derived from <out>
#   6. copy the junit XML, screenshots and guest serial log into <out>/harness;
#      exit with the harness exit code
#
# Environment:
#   GH_TOKEN        GitHub token for the QEMU release download
#                   (GitHub Actions: ${{ github.token }})
#   LOBSTER_* / TMPDIR  derived from --out unless already set

set -euo pipefail

usage() {
    cat <<EOF
Usage: $(basename "$0") --emulator <emulator checkout> --out <dir>
    [--platform linux-aarch64|linux-x86_64]
    [--qemu <path to qemu-system-aarch64>]

Requires: gh (authenticated), git, cargo, python3, Pillow, e2fsprogs.
EOF
}

EMULATOR=""
OUT=""
PLATFORM=""
QEMU_BIN=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        -h|--help)
            usage
            exit 0
            ;;
        --emulator)
            EMULATOR="$2"
            shift 2
            ;;
        --out)
            OUT="$2"
            shift 2
            ;;
        --platform)
            PLATFORM="$2"
            shift 2
            ;;
        --qemu)
            QEMU_BIN="$2"
            shift 2
            ;;
        *)
            echo "error: unknown argument: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

if [[ -z "$EMULATOR" || -z "$OUT" ]]; then
    echo "error: --emulator and --out are required" >&2
    usage >&2
    exit 2
fi

if [[ ! -d "$EMULATOR" ]]; then
    echo "error: emulator checkout not found: $EMULATOR" >&2
    exit 1
fi

REPO="$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)"
cd "$REPO"

if [[ -z "$PLATFORM" ]]; then
    case "$(uname -m)" in
        aarch64)  PLATFORM=linux-aarch64 ;;
        x86_64)   PLATFORM=linux-x86_64 ;;
        *)        echo "error: unsupported platform: $(uname -m)" >&2; exit 1 ;;
    esac
fi

mkdir -p "$OUT"
# Absolute paths: qemu-img resolves a relative backing file against the overlay's own directory.
OUT="$(cd "$OUT" && pwd)"
EMULATOR="$(cd "$EMULATOR" && pwd)"

# --- commits, printed at the start ---
KERNEL_COMMIT="$(git -C "$REPO" rev-parse --short HEAD)"
EMULATOR_COMMIT="$(git -C "$EMULATOR" rev-parse --short HEAD)"
# One exact commit, so that a new QEMU never changes a gate result unseen.
QEMU_PIN="$(tr -d '[:space:]' < "$REPO/tools/qemu.pin")"
if [[ "$QEMU_PIN" =~ ^[0-9a-f]{40}$ ]]; then
    QEMU_RELEASE="qemu-${QEMU_PIN:0:7}"
else
    QEMU_RELEASE="$QEMU_PIN"
    QEMU_PIN=""
fi
echo "kernel commit:    $KERNEL_COMMIT"
echo "emulator commit:  $EMULATOR_COMMIT"

# --- 1. provision qemu (and verify its exact commit from VERSIONS.json) ---
if [[ -z "$QEMU_BIN" ]]; then
    ARCHIVE="lobster-qemu-${PLATFORM}.tar.gz"
    QEMU_DIR="$OUT/qemu"
    mkdir -p "$QEMU_DIR"
    find "$QEMU_DIR" -mindepth 1 -delete
    gh release download "$QEMU_RELEASE" -R jlaportebot/lobster-qemu \
        -p "$ARCHIVE" -p SHA256SUMS -D "$QEMU_DIR"
    (cd "$QEMU_DIR" && sha256sum -c --ignore-missing SHA256SUMS)
    if gh release download "$QEMU_RELEASE" -R jlaportebot/lobster-qemu \
        -p VERSIONS.json -D "$QEMU_DIR" 2>/dev/null; then
        (cd "$QEMU_DIR" && sha256sum -c --ignore-missing SHA256SUMS)
        QEMU_COMMIT="$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["platforms"][sys.argv[2]]["commit"])' \
            "$QEMU_DIR/VERSIONS.json" "$PLATFORM")"
        if [[ -n "$QEMU_PIN" && "$QEMU_COMMIT" != "$QEMU_PIN" ]]; then
            echo "error: $QEMU_RELEASE archive for $PLATFORM is commit $QEMU_COMMIT, expected $QEMU_PIN" >&2
            exit 1
        fi
    else
        QEMU_COMMIT="$(gh release view "$QEMU_RELEASE" -R jlaportebot/lobster-qemu \
            --json targetCommitish -q '.targetCommitish')"
    fi
    echo "qemu commit:      $QEMU_COMMIT  ($QEMU_RELEASE, $PLATFORM, jlaportebot/lobster-qemu)"
    tar -xzf "$QEMU_DIR/$ARCHIVE" -C "$QEMU_DIR" --strip-components=1
    QEMU_BIN="$QEMU_DIR/bin/qemu-system-aarch64"
    if [[ ! -x "$QEMU_BIN" ]]; then
        echo "error: qemu-system-aarch64 not found in bundle: $QEMU_BIN" >&2
        exit 1
    fi
else
    echo "qemu commit:      user-provided (--qemu)"
    if [[ ! -x "$QEMU_BIN" ]]; then
        echo "error: --qemu is not executable: $QEMU_BIN" >&2
        exit 1
    fi
fi
echo "qemu binary: $QEMU_BIN"

# --- 2. build the kernel ---
EMULATOR_REPO=/nonexistent tools/install-kernel.sh >/dev/null
KERNEL_IMG="$REPO/build/kernel8.img"
if [[ ! -f "$KERNEL_IMG" ]]; then
    echo "error: kernel build did not produce $KERNEL_IMG" >&2
    exit 1
fi
echo "kernel built: $KERNEL_IMG"

# --- 3. base disk ---
python3 "$EMULATOR/tools/mkbase.py" --output "$OUT/base.img" --force

# --- 4. harness environment (state dirs live under <out>) ---
LOBSTER_KERNEL="${LOBSTER_KERNEL:-$KERNEL_IMG}"
LOBSTER_QEMU="${LOBSTER_QEMU:-$QEMU_BIN}"
LOBSTER_BASE_DISK="${LOBSTER_BASE_DISK:-$OUT/base.img}"
LOBSTER_DTB="${LOBSTER_DTB:-$EMULATOR/bcm2712-rpi-5-b.dtb}"
LOBSTERVM_HOME="${LOBSTERVM_HOME:-$OUT/vmhome}"
LOBSTERVM_RUNTIME="${LOBSTERVM_RUNTIME:-$OUT/vmrun}"
TMPDIR="${TMPDIR:-$OUT/tmp}"
export LOBSTER_KERNEL LOBSTER_QEMU LOBSTER_BASE_DISK LOBSTER_DTB
export LOBSTERVM_HOME LOBSTERVM_RUNTIME TMPDIR
mkdir -p "$LOBSTERVM_HOME" "$LOBSTERVM_RUNTIME" "$TMPDIR"

# --- 5. run the harness ---
RUN="$OUT/harness-run"
mkdir -p "$RUN"

# The harness deletes its VM on exit, taking the guest serial log with it. Keep
# a copy, so that a guest that panics or stops answering can be diagnosed.
SERIAL_COPY_INTERVAL_S=2
keep_serial_log() {
    local log
    while true; do
        for log in "$LOBSTERVM_RUNTIME"/*/serial.log; do
            [[ -f "$log" ]] && cp "$log" "$RUN/serial.log" 2>/dev/null
        done
        sleep "$SERIAL_COPY_INTERVAL_S"
    done
}
keep_serial_log &
SERIAL_KEEPER_PID=$!
trap 'kill "$SERIAL_KEEPER_PID" 2>/dev/null || true' EXIT
echo "running GUI harness with kernel $LOBSTER_KERNEL ..."
HARNESS_RC=0
set +e
python3 "$EMULATOR/tools/gui_test_vm.py" \
    --kernel "$LOBSTER_KERNEL" \
    --junit "$RUN/results.xml" \
    --output-dir "$RUN"
HARNESS_RC=$?
set -e

# --- 6. copy junit + screenshots into <out>/harness ---
HARNESS_DIR="$OUT/harness"
mkdir -p "$HARNESS_DIR"
cp "$RUN/results.xml" "$HARNESS_DIR/results.xml"
# screenshots are written directly into --output-dir
cp "$RUN"/*.png "$HARNESS_DIR/" 2>/dev/null || true
cp "$RUN/serial.log" "$HARNESS_DIR/serial.log" 2>/dev/null || true

exit "$HARNESS_RC"
