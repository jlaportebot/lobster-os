# LobsterOS

A bare-metal `#![no_std]` Rust desktop operating system written for the Raspberry Pi 5 (BCM2712).

Today it runs in an emulator: the [lobster-qemu](https://github.com/jlaportebot/lobster-qemu) `raspi5b`
machine, driven by [pi5-emulator](https://github.com/jlaportebot/pi5-emulator). It has not been shown to boot
on a real Pi 5.

## What works (in the emulator)

- A desktop with a window manager: stacking windows, taskbar, start menu, desktop icons, snapping,
  4 workspaces, notifications, lock screen, dark and light themes, wallpapers.
- Apps: Terminal, Files, Editor, Calculator, Clock, Task Manager, Settings, App Store, Image Viewer,
  Browser (basic pages only), Notes, About, Help.
- A shell on the serial console and in the Terminal window, with history (Up/Down), redirection and
  a few dozen built-in commands. Run `help` for the list.
- Persistent storage on ext2, and a shared folder with the host.
- Network fetches through the emulator's `lobster-net` device, and a signed package index.
- Small programs in user mode, and MicroPython.

## What does not work yet

- **Real hardware.** Several drivers use addresses or chips that the Pi 5 does not have (GENET Ethernet,
  SD host, mailbox, GPIO, PWM audio, power management). USB, Wi-Fi and Bluetooth have never run.
- **Ordinary Linux programs.** The system call layer is private and partial, and some calls report success
  without doing anything.
- **Multitasking.** The desktop loop is the scheduler: a system call cannot sleep, and a long command
  in the shell stops the desktop until it ends. Only one core does the work.
- **Pipes and redirection.** `>`, `>>` and `|` work on the output of `cat`, `ls`, `head`, `tail`,
  `grep`, `sort`, `uniq`, `cut`, `wc`, `find`, `ps`, `df`, `uname`, `date`, `env`, `echo`, `help`,
  `history`, `dmesg`, `mem`, `free`, `uptime`, `kill`, `tee` and a few other status commands. On any other
  command they are refused and nothing runs. Only `tee` reads a pipe, and `<` is ignored. A line that
  reads the file it writes is refused, as is redirecting into `/share`. A file is written only after
  its command succeeded (`grep` with no match counts as a failure); output is held in memory, at most
  512 KiB per file, and written over the file in place, so a power cut or full disk during that write can still damage it.
- **Keyboard input in the Terminal.** A program that reads the keyboard is ended. The Python prompt and
  `input()` work on the serial console only.
- **Python scripts.** The built-in interpreter ignores its arguments: `python FILE` does not run the
  file, it opens the prompt (which the Terminal ends at once).
- **Command history.** Lines that carry a password, token or key in a recognised form are not kept.
  Do not rely on that for every command. The file's owner-only mode is not stored on disk.
- **Line editors in the Terminal.** `vi`, `ed`, `nano`, `code`, typed `tee` input and password prompts
  work only on the serial console. Use `edit FILE` in the Terminal.

The plan for the kernel core is in [ADR 0003](docs/adr/0003-linux-abi-kernel-core.md) and for the machine
in [ADR 0004](docs/adr/0004-faithful-pi5-machine.md); the open work is in [the roadmap](docs/ROADMAP.md).

## Build and run

Needs a Rust toolchain with the `aarch64-unknown-none` target, and the two repositories above.

```bash
# Build the emulator kernel and install it for lobstervm
tools/install-kernel.sh

# In the pi5-emulator checkout
./lobstervm.sh create dev && ./lobstervm.sh start dev
```

## Test

```bash
# Host unit tests (use your host's target triple)
RUSTFLAGS="" cargo test --features std --target x86_64-unknown-linux-gnu --lib

# Lint and format
cargo clippy --target aarch64-unknown-none --release -- -D warnings
cargo clippy --target aarch64-unknown-none --release --features qemu_raspi5b -- -D warnings
cargo fmt --check
```

The GUI harness (`tools/gui_test_vm.py` in pi5-emulator) runs on every push to master through
`.github/workflows/gui-harness.yml`.

## Keyboard shortcuts

| Shortcut | Action |
|----------|--------|
| `Super+Left` / `Super+Right` | Snap the window to a half |
| `Super+Up` / `Super+Down` | Maximize / minimize |
| `Super+D` | Show the desktop |
| `Super+Alt+1..4` | Switch workspace |
| `Alt+Tab` | Switch windows |
| `Alt+F4` | Close the window |
| `Up` / `Down` | Shell history (Terminal) |
| `Ctrl+C` / `Ctrl+L` | Cancel the line / clear the screen (Terminal) |
| `Ctrl+V`, `Ctrl+Shift+C` | Paste / copy the typed line (Terminal) |

## Layout

`src/apps` applications, `src/wm` window manager, `src/shell` shell, `src/fs` file systems,
`src/drivers` drivers, `src/sched` and `src/memory` kernel core.

## License

MIT, see [LICENSE](LICENSE).
