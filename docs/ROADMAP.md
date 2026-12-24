# LobsterOS + Pi 5 Emulator — Master Roadmap

**This is the single source of truth.** It replaces the earlier plan documents (in git history) and absorbs the
open items of `docs/AUDIT_2026-10-25.md` (the audit stays as the evidence file; its `Qn`
numbers are cross-referenced here).

**Goal.** A Rust desktop operating system built specifically for the Raspberry Pi 5, usable
like any mainstream desktop OS (files, browser, settings, apps, multitasking), plus a
VirtualBox-style emulator of the Pi 5 that it runs in.

**Repos**

| Repo | Path on the dev Pi | Remote |
|---|---|---|
| OS kernel + desktop | `/mnt/data/sd-overflow/LobsterOS/lobster-os` | `jlaportebot/lobster-os` (master) |
| Emulator front end (`lobstervm`, harness, images) | `/mnt/data/sd-overflow/pi5-emulator-repo` | `jlaportebot/pi5-emulator` (master) |
| QEMU fork (raspi5b machine + lobster devices) | `/mnt/data/sd-overflow/qemu-src` | `jlaportebot/lobster-qemu` (lobster/main) |

**Legend:** `[x]` done and verified live · `[~]` partly done · `[ ]` not started.
Every item names how it is verified. Nothing is ticked without that check passing.

**Dev loop (short form).** Build in the kernel repo with
`cargo build --release --target aarch64-unknown-none --features qemu_raspi5b`, run
`tools/install-kernel.sh`, then drive a VM with `lobstervm` (emulator repo):
`./lobstervm.sh start dev --headless --wait`, `shell`, `click`, `screenshot`.
Gate every push on `tools/gui_test.py` in the emulator repo.

---

## 0. Where things stand

**2026-11-19:** execution-order steps 1–2 are done (desktop core incl. fonts, icons, taskbar, start menu), plus Settings O4.1, persistent system state (ADR 0001), desktop icons O3.4 (rubber-band left), caches + KVM, portable QEMU builds E3.1 and portable `lobstervm` E3.2; in flight: Browser v2 O4.3, Files O4.2, installers E3.3/E3.4, cursor O2.8, QEMU device hardening; next: lock screen O3.8 + CSPRNG O1.5, mouse wheel, App Store O4.6. The list below is the original 2026-11-09 baseline, kept for reference.

### Baseline (verified 2026-11-09)

Baseline measured this session: kernel builds clean, boots to desktop in ~1.2–2.0 s guest
time under TCG, GUI harness 10/10.

What exists: EL0 processes with GUI syscalls, a window manager with panel/start
menu/notifications/alt-tab, 12 built-in apps, ext2 persistence, package install over the
network, MicroPython, C compile via the host, multi-user records, 133 host unit tests, CI.

What is wrong, in order of how much it hurts a desktop user (all seen live this session):

1. **The desktop boots into a cluttered demo.** Five app windows open at boot, kernel log
   lines scroll into the Terminal window as a staircase (no CR handling), desktop icons sit
   underneath the Terminal, the clock reads `00:00`.
2. **Window stacking is fake.** Built-in apps paint straight into the framebuffer in a fixed
   order (`wm::tick`), not in z-order, and there are no per-window surfaces
   (`compositor::composite` is a no-op on QEMU). Overlapping windows bleed through each
   other, and one app's redraw forces everything after it to redraw.
3. **Most windows cannot be used with the mouse.** Settings has no input at all, Files and
   the Calculator ignore clicks, tray popups ignore clicks, the App Store is an empty window.
4. **The browser panics the kernel** on `browser http://example.com`
   (`apps/browser.rs:249`, line buffer never reset; entity decoding is also mangled).
5. **Text and icons look like a 1990 BIOS.** One 8×16 bitmap font, icons are coloured blobs,
   rounded corners leave black artefacts.
6. **No power control or wall clock.** `shutdown` spins forever; no RTC.
7. **A non-sleeping app freezes the whole desktop** (no real preemption, audit Q5), and apps
   still share kernel-visible mappings in places (audit Q4 steps 3+).
8. **Login accepts anyone** (audit Q14).
9. **Emulator front end is a pile of scripts** with hard-coded paths, a stale Tk launcher
   that passes flags the machine rejects, and a harness that writes to the tracked base disk.

---

## Part E — The emulator ("VirtualBox for the Pi 5")

### E1. Machine model (QEMU fork)
- [x] **E1.1 `lobster-sys` device** at `0x7d50_0000`: guest power-off/reboot, host UTC clock +
      timezone offset, guest state register, preferred-resolution hint (`LBST_RES`).
      *Verified:* `xp /4wx 0x7d500010` returns the host epoch.
- [x] **E1.2 RAM variants**: `raspi5b-2g`, `raspi5b` (4 GB), `raspi5b-8g`, `raspi5b-16g`; board
      revision memory fields corrected. *Verified:* `-M help` lists all four with the right RAM.
- [x] **E1.3 Quiet device tree fix-ups** (audit Q20): removal list de-duplicated, one optional
      summary line instead of ~35 warnings.
- [x] **E1.4 GIC "duplicate property" errors** at realize (double init in `bcm2712.c`).
      *Closed 2026-11-16:* no longer reproduces on either QEMU build (stale).
- [x] **E1.5 Device config as properties**, not environment variables (`LBST_DISKIMG`,
      `LBST_SHARE`, `LBST_RES` → `-global`/machine options); keep env as fallback.
      *Verified 2026-11-17:* `lobster-disk` `drive`/`diskimg` properties, `-drive if=none,id=lobsterdisk` now requests write permission (guest writes used to abort QEMU); env fallback kept.
- [ ] **E1.6 Host clipboard bridge** in `lobster-sys` (text both ways via QEMU's clipboard API).
- [ ] **E1.7 Host-driven resize**: resizing the VM window sends the guest a new mode.
- [ ] **E1.8 Real Pi 5 peripherals** so a stock Pi 5 kernel can use them instead of the
      paravirtual lobster devices: RP1 GPIO/UART/I2C/SPI behaviour, SDHCI on RP1, xHCI USB
      (keyboard/mouse/storage), GENET/Cadence Ethernet with a user-mode network backend,
      HDMI/pixelvalve timing, RNG, thermal sensor, PWM fan, RTC, watchdog/PM reset.
- [ ] **E1.9 Raspberry Pi OS boots** to a serial login (today: no console output). Needs
      E1.4 + timer/IRQ path review + E1.8 UART/SD at minimum.
- [ ] **E1.10 SMP**: bring cores 1–3 up via the spin-table/PSCI path the guest expects.
- [ ] **E1.11 Debug view** (audit Q22): `info ltasks`, `lbt <pid>` monitor commands.
- [x] **E1.12 Deterministic mode** (audit Q21): `-icount` profile for the harness.
      *Verified 2026-11-16:* deterministic clock mode (QEMU 767ab9f).
- [~] **E1.13 Performance**: profile TCG hot paths for the desktop workload; evaluate KVM on
      the Pi 5 host (same CPU: Cortex-A76) behind a `--accel kvm` option. *KVM works end to end
      since 2026-11-18 (QEMU in-kernel GIC + kernel D/I-cache enable): `lobstervm --accel kvm`
      (emulator bfcc749) boots to desktop-ready in ~0.9 s vs ~1.4 s under TCG, GUI harness 12/12
      under both; TCG stays the default (CI). Left: TCG hot-path profiling.*

### E2. `lobstervm` — VM manager (emulator repo)
- [x] **E2.1 Core library**: VM definitions on disk (`~/.local/share/lobstervm/<name>/vm.json`),
      per-VM qcow2 disk layered on the pristine base image, detached QEMU with a runtime
      directory (monitor socket, serial FIFO, logs, pid). No hard-coded paths.
- [x] **E2.2 CLI** (`lobstervm.sh`): `list create modify show delete start stop reset pause
      resume factory-reset snapshot screenshot click move drag key type shell hmp serial doctor`.
      *Verified:* create → `start --headless --wait` → `shell uptime` → `screenshot`.
- [x] **E2.3 Graphical manager** (`lobstervm gui`): VM list, details pane, New/Settings
      dialogs, Start/Stop/Pause/Reset, snapshot tree, live serial console, screenshot button.
      *Verified:* `lobstervm gui` (tkinter, emulator 4997a86).
- [x] **E2.4 Clean guest shutdown** from the manager (`stop` → guest `shutdown` → QEMU exits)
      and guest-initiated reboot. Needs O1.1.
      *Verified 2026-11-17:* `lobstervm stop` types `shutdown`, QEMU exits, data written before persists across restart.
- [x] **E2.5 Harness on `lobstervm`**: port `tools/gui_test.py` to `Machine`, throwaway disk
      per run (never touch the tracked base image), unique runtime paths, JUnit-style summary.
      *Verified:* `tools/gui_test_vm.py` on `lobstervm.Machine`, throwaway overlay per run, JUnit output.
- [x] **E2.6 Desktop integration**: one `.desktop` launcher, icon, `install.sh` that puts
      `lobstervm` on `PATH`; delete the stale `run_*.sh`, `lobsteros_gui.py`, `vm.sh`, tracked
      `__pycache__`, and the stale `hw/` + `include/` copies of QEMU sources.
      *Verified 2026-11-17:* `install.sh` links `lobstervm` into `~/.local/bin` and installs `lobstervm-gui.desktop`; stale launchers and source copies removed.
- [x] **E2.7 Disk tools**: `lobstervm disk import/export/resize`, build the base image from a
      manifest (`tools/mkbase.sh`) instead of tracking a 64 MB binary.
      *Verified 2026-11-16:* `lobstervm disk info/export/import/resize`; `tools/mkbase.py` builds an fsck-clean base image from a tracked tree.
- [x] **E2.8 Unit tests** for `lobstervm` (config validation, command line, HMP parsing) in CI.
      *Verified:* 158 unit tests + ruff in emulator CI.
- [x] **E2.9 Docs**: README rewritten around `lobstervm`; STATUS.md regenerated from facts.
      *Verified 2026-11-17:* emulator f3b2716.

### E3. One-click installers (Windows, macOS, Linux) — requested 2026-11-17, re-confirmed 2026-11-18
Goal: a user downloads one file for their OS, double-clicks it, and gets LobsterVM with the
LobsterOS kernel + base disk + our QEMU fork, ready to create and start a VM. Everything is built
and tested by CI; nothing is hand-assembled.
- [x] **E3.1 Portable QEMU fork**: lobster devices build on Linux, macOS and Windows (no POSIX-only
      calls); CI matrix (`lobster-qemu` `.github/workflows/lobster-build.yml`) builds
      `qemu-system-aarch64` for linux-x86_64, linux-arm64, macos-arm64, windows-x86_64, boots the
      LobsterOS kernel headless to `desktop-ready` on each, checks the bundle is self-contained, and
      publishes a rolling `qemu-nightly` release.
      *Verified 2026-11-18:* run 44403570985 green on all four + publish; `qemu-nightly` (3a0ab1b) has the
      four archives + SHA256SUMS; the linux-aarch64 archive, checksum-verified and run with
      `env -i PATH=/usr/bin:/bin`, boots kernel 366a773 to desktop-ready (1.7 s). Guest URL fetches now
      spawn curl without a shell (the old popen command line was injectable from the guest).
- [x] **E3.2 Portable `lobstervm`**: no Unix-socket/FIFO/`/tmp` assumptions (TCP or named-pipe
      channels on Windows), per-OS data dirs, display backend auto-pick (gtk/cocoa/sdl), finds a
      bundled QEMU next to itself; PyInstaller spec; unit tests + harness on all three OSes in CI.
      *Verified 2026-11-18:* Unix-socket/TCP channels, portable process control, per-OS dirs, display auto, bundle discovery, PyInstaller spec + bundle assembler + smoke test; CI unit tests + PyInstaller green on ubuntu/macos/windows; harness 12/12 on both transports; local bundle smoke passed (emulator 51af4d2). Live Windows/macOS runs arrive with E3.3's smoke matrix.
- [x] **E3.3 Release pipeline** (emulator repo): on tag / nightly, gather `kernel-nightly`
      (kernel8.img), `qemu-nightly` (per OS), base disk from `tools/mkbase.py`, frozen `lobstervm`
      → Windows Inno Setup `.exe` (Start-menu + desktop shortcut), macOS `.dmg` (drag-to-Applications
      `.app`), Linux AppImage (+ `.deb` if cheap). Each installer is installed and smoke-tested on a
      clean runner of its OS (install → create VM → start headless → `desktop-ready` → shell
      `uptime` → screenshot artefact → uninstall), then attached to a GitHub Release with SHA256SUMS.
- [x] **E3.4 Docs**: README "Install" section with the three download links and first-run steps;
      unsigned-binary notes (SmartScreen / Gatekeeper) stated plainly.
      *Verified 2026-11-25:* emulator v0.1.0 (634b267) release run 45698277748 all green — 4 packages, 4 per-OS
      install+smoke jobs, publish; orchestrator e2e of the aarch64 AppImage on a Pi 5 (SHA256SUMS OK, create/start/
      shell/screenshot/stop/delete, desktop ready 6.5 s). Since 3dd905a any AppImage arguments go to the CLI.

---

## Part O — The operating system

### O1. Platform services
- [x] **O1.1 Power**: `shutdown`/`reboot` through `lobster-sys` on QEMU, PSCI/PM watchdog on
      hardware; filesystems synced first. *Verify:* `shutdown` makes QEMU exit 0; `reboot`
      prints a second boot banner.
      *Verified 2026-11-09:* `shutdown` exits QEMU 0; `reboot` reboots (lobster-sys).
- [x] **O1.2 Wall clock**: read host RTC at boot, keep time with the arch timer, timezone,
      `date` command, panel clock shows real local time and date.
      *Verified 2026-11-09:* RTC from lobster-sys at boot, `date`, panel clock shows local time.
- [x] **O1.3 Resolution from the VM manager**: honour the `lobster-sys` hint at boot.
      *Verified 2026-11-09:* `LBST_RES` hint honoured at boot.
- [ ] **O1.4 Memory sizing**: frame allocator and heap sized from the device tree for
      2/4/8/16 GB. *Verify:* `mem` total matches on each machine variant.
- [x] **O1.5 Entropy + crypto hygiene**: seeded CSPRNG for ASLR, salts, TLS later.
      *Verified 2026-11-19:* HMAC_DRBG (SHA-256) seeded from the lobster-sys host entropy register (QEMU ≥ 1.1),
      CNTVCT jitter, RTC and platform words, reseeded every 256 requests; `/dev/urandom` + `getrandom` use it;
      `getrandom` reachable from EL0 and confined to the EL0 window (0a3b886, gate 737 tests).

### O2. Graphics stack (the keystone for "looks and behaves like a desktop")
- [x] **O2.1 Surface compositor**: every window owns an off-screen surface; apps draw in
      window-local coordinates; the compositor blends wallpaper → windows in z-order → shell
      overlays into a back buffer and copies only damaged rectangles to the framebuffer.
      Removes the fixed draw order, the redraw cascades and the bleed-through.
      *Verify:* overlap two windows, raise each in turn, pixel-check the overlap region.
      *Verified 2026-11-10:* scene compositor with per-window surfaces (merge 6befb0a).
- [x] **O2.2 Hit regions**: apps register clickable rectangles while drawing; one router
      stage dispatches presses to the topmost window's region. Replaces per-app router stages.
      *Verified 2026-11-16:* hit-region registry + single click router (ed69507, 7ba9f51 EL0/tab-strip fix).
- [x] **O2.3 Font engine** (audit Q24): anti-aliased proportional UI font and a monospace
      font, several sizes, generated at build time into alpha atlases; `text::draw/width`.
      *Verified 2026-11-17:* Inter (UI) + DejaVu Sans Mono atlases, `src/display/text.rs` (`draw`, `width`, `draw_fitted`); used by taskbar, start menu, dialogs.
- [x] **O2.4 Icon set**: real 48/24 px icons for apps, files, folders, tray, generated at
      build time; used by desktop, start menu, panel, Files.
      *Verified 2026-11-17:* app/file icons at 48/32/24/16 + tinted symbolic glyphs (`src/display/icons.rs`); desktop, taskbar, start menu use them (Files moves over in O4.2).
- [ ] **O2.5 Effects**: soft shadows, clean rounded corners (no black artefacts), open/close/
      minimise animations, snap preview (audit Q17).
- [ ] **O2.6 Image decoders**: PNG (inflate) and JPEG baseline, for wallpapers, the image
      viewer and the browser.
- [ ] **O2.7 Wallpaper images**: picture wallpapers from `/sd`, fit/fill/centre.
- [ ] **O2.8 Cursor set**: arrow, I-beam, hand, resize (4), busy, with correct hotspots
      (audit Q9b).
- [ ] **O2.9 HiDPI scale factor** (100/125/150/200 %).
- [ ] **O2.10 V3D GPU acceleration** on hardware (long-term).

### O3. Desktop shell
- [x] **O3.1 Clean boot**: no windows at boot; kernel log stays on serial/`dmesg`, not in the
      Terminal; icon grid on the desktop; first-run welcome only once.
      *Verified 2026-11-16:* no app windows at boot, kernel log off the Terminal, Welcome once (marker on /sd).
- [x] **O3.2 Taskbar**: start button, pinned + running apps with titles, click to
      focus/minimise, tray (network, volume, clock with date), show-desktop corner.
- [x] **O3.3 Start menu**: real icons, search box, All apps incl. installed packages, user
      row, power row (lock, log out, restart, shut down).
      *Verified 2026-11-18:* live search + keyboard, pinned grid, All apps with `pkg install`ed apps, power menu (Restart/Shut down work; Lock/Log out disabled until O3.8), Super/Esc/outside click close; above the panel at 1920×1080…800×600 (bd672c9, gate 354 tests, harness 12/12).
- [~] **O3.4 Desktop icons**: grid layout, drag to arrange (persisted), rubber-band select,
      double-click to open, files in `~/Desktop` appear as icons, right-click menu
      (new folder/file, change wallpaper, display settings).
      *Verified 2026-11-18:* all of it except rubber-band select (left): grid, drag persisted across reboot, double-click opens apps and files (Editor), `~/Desktop` files as icons, right-click menu; start menu and desktop routing coexist (c81fd39, gate 391 tests, harness 12/12).
- [ ] **O3.5 Window management polish**: resize from all edges with cursor feedback, snap
      preview, keyboard shortcuts (Super, Alt+Tab, Alt+F4, Super+arrows, Super+E/T/L),
      window list previews.
- [x] **O3.6 Dialogs** (audit Q9a): alert/confirm/prompt, file open/save picker.
      *Verified 2026-11-16:* modal alert/confirm/prompt + file picker; modal blocks clicks underneath.
- [x] **O3.7 Notifications + quick settings** (volume, brightness, network, theme toggle).
      *Verified 2026-11-16:* notification centre + quick settings popup with working sliders.
- [x] **O3.8 Lock screen + login with passwords** (audit Q14): salted hash, lock on demand,
      logout tears the session down.
      *Verified 2026-11-19:* PBKDF2-SHA256 salted hashes (legacy `$sha256$` upgraded on login), lock screen (Super+L,
      start menu, `lock`) with input gating and a 5-failure cooldown, log out tears the session down to the greeter,
      boot greeter when an account has a password, Settings change/remove password (0a3b886, gate 737, harness 12/12).
- [ ] **O3.9 Clipboard**: system-wide text clipboard, Ctrl+C/V/X in every text field, host
      bridge via E1.6.
- [ ] **O3.10 Drag and drop** between Files, desktop and apps.
- [ ] **O3.11 Widgets toolkit**: buttons, checkboxes, sliders, text inputs, lists, tabs,
      scrollbars, menus — one shared implementation used by every built-in app.
- [ ] **O3.12 Accessibility basics**: keyboard navigation everywhere, high-contrast theme,
      large-text mode.
- [ ] **O3.13 Desktop widget layer**: clock/weather widgets on the wallpaper.
- [ ] **O3.14 Workspace grouping** in the window list previews (O3.5).
- [ ] **O3.15 Unsaved-changes guard**: dirty marker in the title bar and a confirmation before
      closing a window with unsaved text.
- [ ] **O3.16 Per-app volume and mute** in the volume tray.
- [ ] **O3.17 Corner radius control** in the theme settings.

### O4. Applications
- [x] **O4.1 Settings**: fully clickable; pages Appearance (theme, accent, wallpaper),
      Display (resolution, scale), Sound, Network, Users (add/remove/password), Date & time,
      Storage, Apps, About; every change applies live and persists.
      *Verified 2026-11-18:* all nine pages on the shared `src/wm/controls/` library; live + persisted
      (`/sd/etc/settings.conf`, restored after reboot); resolution keep/revert; add user; uninstall;
      Tab/Shift+Tab focus (30b9b03, gate 480 tests, harness 12/12). Disabled with a reason until their
      features exist: scale (O2.9), passwords (O3.8). Gaps: no mouse wheel (QEMU input has no wheel
      events), dropdown popups clip to the window, keyboard focus starts only after a click.
- [x] **O4.2 Files**: mouse selection, double-click open-with by type, back/forward/up,
      breadcrumb, new/rename/delete/copy/cut/paste, drag-move, properties, trash, list/icon
      views, sidebar places, shared folder.
      *Verified 2026-11-19 (phase 1):* new `src/apps/files/` on the shared controls — list/icon views, sortable
      columns, places sidebar, clickable breadcrumb, back/forward/up, click/Ctrl/Shift multi-select with totals,
      copy/cut/paste with "(copy)" naming + rollback, rename, new folder/file, delete, item + background context menus,
      open-with through the desktop opener, `/share` listing, layout at 800×600 (f2b11fb, gate 641 tests, harness
      12/12). *Phase 2 verified 2026-11-25:* trash, properties, drag-move, type-ahead, disabled Paste state, writes
      into `/share` (8c37bf5, gate 780 tests, harness 12/12). Nits left: "Move 1 item(s)" wording, dotfiles shown
      in Home, `/share` delete/rename only unit-tested.
- [~] **O4.3 Browser v2**: fix the panic; HTML tokenizer + block/inline layout (headings,
      paragraphs, lists, links, emphasis, pre, tables-lite), proportional text, address bar,
      back/forward/reload, clickable links, scrolling, history/bookmarks, images (O2.6),
      basic CSS colours; HTTPS through the host proxy on QEMU; native TLS on hardware later.
      *2026-11-10:* panic on repeated/large responses fixed, entity decoding fixed (ff1b0c9).
      *Verified 2026-11-19:* v2 engine — tolerant tokenizer (entities, UTF-8, script/style skipped), document model,
      proportional block/inline layout (h1–h6, lists, blockquote, pre, tables-lite, links, emphasis), status-aware fetch
      (404/500 bodies render), clickable links with hover URL, back/forward/reload, `#anchor` jumps, bookmarks + history
      persisted under `/etc/browser`, error page with Retry; a 512 KiB page lays out in ~0.5 s under TCG (62b98c7, gate
      563 tests, harness 12/12). Left: images (needs O2.6), CSS colours/`display:none`, forms, wheel scrolling.
- [ ] **O4.4 Terminal**: own shell per tab, correct CR/LF, scrollback, copy/paste, resize
      reflow (audit Q15).
- [ ] **O4.5 Text editor / Code**: undo/redo, selection, click-to-place, syntax highlight,
      run button (compile + run with output pane) (audit Q8, Q16).
- [x] **O4.6 App Store**: real catalogue from the package index, install/remove/update with
      progress, installed apps appear in the start menu (audit Q11).
      *2026-11-18:* `pkg install`ed apps and the package database now persist across reboot (ADR 0001, abdcb1c).
      *2026-11-26:* App Store GUI (browse, search, details, install/open/remove, offline mode) on an ed25519-signed
      catalogue built by `tools/pkgrepo.py` and published by the `pkg-repo` workflow; a tampered index is refused.
- [x] **O4.7 Calculator**: mouse input, decimals, history, shared window frame (audit Q17).
      *Verified 2026-11-16:* mouse keypad through hit regions, decimals, history line; `5 % 0` does not panic.
- [ ] **O4.8 Task Manager**: per-process CPU/memory, end task, performance graphs.
- [ ] **O4.9 Image viewer** (PNG/JPEG/BMP, zoom, next/previous), **Notes**, **Clock**
      (alarm/timer/stopwatch), **Screenshot tool**, **Paint**, **Minesweeper/Solitaire**,
      **Media player** (WAV first), **PDF/Markdown viewer**, **Archive tool**.
- [ ] **O4.10 Help / welcome app** documenting the OS from inside it.

### O5. Kernel
- [x] **O5.1 Per-process address spaces** (audit Q4): every EL0 process runs on its own TTBR0
      root with a per-root ASID (ADR 0002); no dual-mapping or window mirror; every syscall pointer
      goes through page-walking `uaccess` (-EFAULT on bad pointers); `two_apps`, `efault` and a
      100-spawn leak check pass under TCG (2026-11-26). Under KVM: pending the early-console fix below.
- [x] **O5.2 Real preemption** (audit Q5): timer IRQ ends an EL0 slice; foreground `run`
      becomes a sliced task. *Verify:* `while(1);` app does not freeze the desktop.
- [x] **O5.3 Signals + Ctrl+C + kill** end to end (audit Q6).
- [ ] **O5.4 SMP**: bring up cores 1–3, per-core run queues, locked task table.
- [ ] **O5.5 Syscall surface for real programs**: `mmap`/`brk`, `fork`/`exec`/`wait`, pipes,
      `poll`, time, sockets — enough for a libc (newlib or relibc) and then ports.
- [ ] **O5.6 Dynamic linking / PIE** (audit Q27, parked until a libc.so exists).
- [ ] **O5.7 Robustness**: OOM handling, kernel stack guard pages, panic screen with
      reboot, watchdog; remove crate-wide lint allows one at a time (audit Q26).
- [ ] **O5.8 Function-size and TODO debt** from the audit (kernel_main 769 lines, shell
      dispatch 731, …) — split when touched.

### O6. Storage and filesystems
- [x] **O6.1 ext2 hardening**: fsck-clean after every harness run (`e2fsck -fn` on the host
      as a test), indirect blocks, large files, free-space accounting, timestamps from O1.2.
      *2026-11-17:* every write path fsck-clean, host test bed with an e2fsck oracle (b36c0f0).
      *2026-11-18:* VFS shows exactly what is on disk: growable node arena (no 128-node / 16-entry /
      32-byte-name caps; 4096-entry dirs, 255-byte names), directories expanded on every read path,
      real size/mode/owner/mtime before open, wall-clock inode timestamps, files at the /sd root
      persist, tolerant of old images' zero-tailed dir blocks (f3223e6; repro vs debugfs identical,
      gate 407 tests, harness 12/12). Remaining caps: 512 KiB per file in the VFS, 8 mounts.
- [ ] **O6.2 FAT32** read/write (boot partition, USB sticks).
- [ ] **O6.3 Page cache + write-back**, `sync` on shutdown.
- [ ] **O6.4 Larger disks**: resize the system image, partition table support.
- [ ] **O6.5 Trash, file metadata, permissions enforced by uid/gid.**

### O7. Networking
- [ ] **O7.1 Guest TCP/IP on QEMU** via an emulated NIC (E1.8) instead of the HTTP proxy
      device; DHCP, DNS, sockets API for user programs.
- [ ] **O7.2 TLS** in the guest (rustls-style no_std stack) for HTTPS without the host proxy.
- [ ] **O7.3 Wi-Fi/Bluetooth on hardware** (CYW43455) — existing code is untested on metal.
- [ ] **O7.4 Network settings UI**, connection indicator, proxy settings.

### O8. Software ecosystem
- [ ] **O8.1 Userland SDK**: `liblobster` (C + Rust) for windows, widgets, files, network;
      documented app template; apps built outside the kernel tree.
- [ ] **O8.2 Move built-in apps out of the kernel** to EL0 processes on the SDK (after O5.1/5.2).
- [ ] **O8.3 Package manager**: dependency resolution, remove/upgrade, signed index
      (ed25519 already linked), GUI in O4.6.
- [ ] **O8.4 Python scripts + modules** (audit Q7), on-device C compiler toolchain as packages.
- [ ] **O8.5 Ports**: a libc, then busybox-class tools, Lua, SQLite, a terminal multiplexer.

### O9. Real hardware (needs a second Pi 5 + serial cable)
- [ ] **O9.1 Boot on metal**: SD image builder, config.txt, UART console, framebuffer.
- [ ] **O9.2 RP1 bring-up** (PCIe → RP1 → USB xHCI, Ethernet, GPIO); recover `rp1.rs` from
      the archived branch (audit Q27).
- [ ] **O9.3 USB HID + mass storage, SD/eMMC, NVMe, HDMI audio, fan/thermal, RTC, power button.**
- [ ] **O9.4 Pi 5-specific optimisation**: Cortex-A76 tuning (`-C target-cpu=cortex-a76`),
      NEON blitters for the compositor, DVFS, 16 K pages evaluation, V3D (O2.10).

### O10. Quality, performance, release
- [ ] **O10.1 Harness coverage**: one end-to-end test per shipped feature (audit Q2 list).
- [ ] **O10.2 Perf budgets** (audit Q18): boot ≤ 2 s guest, idle ≥ 30 fps, input latency,
      `perf` command, CSV tracked per release.
- [ ] **O10.3 CI**: build the QEMU-feature kernel, boot it headless, run a smoke subset.
- [ ] **O10.4 Nightly build + release notes** (audit Q19), versioned releases with images.
- [ ] **O10.5 Docs**: user guide, developer guide, architecture overview kept in sync.

---

## Execution order

Work top to bottom; each step is committed and pushed when its check passes.

1. **Foundations** — E1.1–E1.3, E2.1–E2.2 (done), O1.1, O1.2, O1.3, E2.4, O4.3 panic fix.
2. **Desktop core** — O3.1, O2.1, O2.2, O2.3, O2.4, O3.2, O3.3.
3. **Apps people expect** — O4.1, O4.2, O4.3, O4.7, O4.6, O3.4, O3.6, O3.8.
4. **Emulator product** — E2.3, E2.5, E2.6, E2.8, E2.9, then E3.1–E3.4 one-click installers (CI-built and CI-tested per OS).
5. **Kernel keystones** — O5.2, O5.3, O5.1 remainder.
6. **Breadth** — the rest of O2–O8, E1.4–E1.13.
7. **Hardware** — O9 once a second board is available.

## Progress log

| Date | Change | Check |
|---|---|---|
| 2026-11-09 | Roadmap written; baseline harness 10/10 | `tools/gui_test.py` |
| 2026-11-09 | E1.1, E1.2, E1.3 (QEMU), E2.1, E2.2 (`lobstervm`) | boot + `shell uptime` + `xp` RTC |
| 2026-11-10 | O2.1 scene compositor, O2.2 hit regions, O4.3 browser panic fix, E2.3 `lobstervm gui` | harness 10/10 |
| 2026-11-16 | O3.1 clean boot, O3.6 dialogs, O3.7 quick settings, O4.7 calculator; E1.5 device properties, E1.12 deterministic clock; E2.7 disk tools + `mkbase.py` | gate + adapted harness 10/10 |
| 2026-11-17 | QEMU: `-drive` backend gets write permission (guest writes no longer abort); host tests serialized on shared globals; E2.4/E2.6 verified | `lobstervm` write/snapshot/restart; 15× host test runs |
| 2026-11-18 | O3.2 taskbar (pinned apps, running windows, tray, calendar); E1.13 KVM accel in QEMU (needs kernel cache enable); E3 one-click installers added to plan | gate 301 tests + harness 12/12 |
| 2026-11-18 | O5.2 timer preemption of EL0 slices, foreground `run` sliced; O5.3 Ctrl+C + `kill` with resource reclaim | gate 319 tests + harness 12/12 + live spinner check |
| 2026-11-18 | O3.3 start menu; E3.2 portable `lobstervm`; O2.3/O2.4/E2.9 ticked (landed 11-17) | gate 354 tests + harness 12/12 (both transports) + bundle smoke |
| 2026-11-18 | D- and I-caches on (SCTLR C/I) with DMA/code cache maintenance; the kernel now boots under KVM | gate 363 tests + harness 12/12 (TCG) + KVM boot to desktop-ready |
| 2026-11-18 | O3.4 desktop icons (all but rubber-band); Welcome window visible again; dialogs dim instead of black; `dmesg` from a bounded kernel-log ring; Terminal runs shell commands and shows their output | gate 391 tests + harness 12/12 + screenshots |
| 2026-11-18 | QEMU input modifiers translated to the HID layout (Shift/Ctrl were swapped); `lobstervm --accel kvm`; `/bin/spin` test programs on the base image; QEMU fork builds portably (E3.1, `qemu-nightly`) | gate 396 tests + harness (Shift path, Esc now asserted) + CI 4/4 platforms |
| 2026-11-18 | O6.1 done: VFS directory fidelity (no node/entry/name caps, metadata on listing, timestamps); heap expansion no longer allocates while full | gate 407 tests + harness 12/12 + guest-vs-debugfs repro |
| 2026-11-18 | O4.1 Settings app + shared controls library; pkg database save truncates (uninstall sticks) | gate 480 tests + harness 12/12 + screenshots of every page |
| 2026-11-18 | Persistent system state: one prefix map puts `/bin /etc /var /usr /apps /opt /root /home` on the disk (ADR 0001); pkg installs, users and settings survive reboot; `/dev`, `/proc`, `/sys` reachable | gate 495 tests + harness 12/12 + reboot persistence check (pkg list, /etc file, e2fsck clean) |
| 2026-11-19 | QEMU: HMP `lclick` honours the button mask, so `lobstervm click --right` and the harness can right-click (39e2987) | harness 12/12 + live desktop right-click menu |
| 2026-11-19 | O4.3 Browser v2: HTML tokenizer + layout engine, status-aware fetch, links/history/bookmarks | gate 563 tests + harness 12/12 + live pages (test page, 404, example.com, info.cern.ch, Wikipedia 512 KiB) |
| 2026-11-19 | O4.2 Files phase 1 (views, selection, clipboard operations, context menus, open-with) | gate 641 tests + harness 12/12 + live screenshots |
| 2026-11-19 | O3.8 lock screen + passwords, O1.5 CSPRNG; uaccess confined to the EL0 window (kernel text was writable via getrandom) | gate 737 tests + harness 12/12 + live lock/greeter/getrandom_test |
| 2026-11-25 | O4.2 Files phase 2 (trash, properties, drag-move, type-ahead, `/share` writes) | gate 780 tests + harness 12/12 |
| 2026-11-25 | E3.3/E3.4 one-click installers: emulator v0.1.0 (Windows .exe, macOS .dmg, Linux AppImage x86_64 + aarch64), each installed and smoke-tested on its OS in CI | release run 45698277748 all green + AppImage e2e on the Pi |
| 2026-11-26 | O4.6 App Store GUI on a signed package catalogue; dropdown lists draw in a screen-space overlay (no clipping at the window edge) | gate 840 tests + harness 11/12 (pkg_install harness expects the old hello demo) + live store screenshots |
| 2026-11-26 | O5.1 per-process address spaces (own TTBR0 + ASID per process, uaccess everywhere); ELF loader shares the frame when two segments meet in one page | gate 861 tests + harness 11/12 (same) + two_apps/efault/leak under TCG + minesweeper live |
| 2026-11-26 | Found: KVM boot hangs since e985e4e (kernel-log ring takes an atomic on every console write before the MMU/caches are on) — fix in progress | bisect over 13 stashed kernels + 4 builds |
