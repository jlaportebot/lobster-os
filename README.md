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
- **Pipes.** A pipeline hands text on only to `tee`.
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
