# ADR 0003: Linux AArch64 ABI on a rebuilt kernel core

Status: accepted (2026-12-21)

## Context

The goal is an OS that runs any program: browsers, video players, compilers, language runtimes.
Porting each of them to a private API is not feasible, so programs must run unmodified.
What the tree does today (c0872b6):

- `sched/syscall.rs` dispatches private numbers 0-95 first and only then a "Linux compatibility"
  table. The ranges overlap: Linux `read` (63) runs our `chmod`, `openat` (56) runs `getgid`.
- That table reports success for calls it does not perform (`futex`, `mprotect`, `rt_sigaction`,
  `newfstatat`, `munmap`, `ioctl`), and several numbers in it are wrong (`mkdir`, `mlock`, `linkat`).
- `process::mmap` returns the same address for every call and records no mapping. `fork` clones an
  empty VMA list. COW sharing is limited to 256 frames, processes to 32.
- The desktop loop in `kernel_main` *is* the scheduler: it runs EL0 slices by `eret` and is resumed
  by the timer. Nothing can sleep inside a syscall, so pipes, futexes, sockets and `wait` cannot block.
- The kernel executes from the low identity map (0x80000 up to about 0x41f2000) in every process root.
  Ordinary static Linux executables are linked at 0x400000, inside that range.

## Decision

1. **One ABI.** `svc #0` with the number in `x8` follows the Linux arm64 table, structure layouts and
   `-errno` results. LobsterOS-only calls (windows, native surfaces) move to numbers from 0x1000 up.
   The old numbers are removed, not kept as aliases; in-tree programs are rebuilt.
2. **No fake success.** A call that is not implemented returns `-ENOSYS` and is counted in
   `/proc/lobster/missing_syscalls`. This makes gaps visible instead of corrupting programs.
3. **Kernel in the high half only.** Text, data, stacks and device mappings live under TTBR1. TTBR0
   belongs to the process: user addresses are 0x1_0000 to 0x7FFF_FFFF_F000.
4. **A real scheduler.** Kernel threads with their own kernel stacks, wait queues, preemption, then
   per-core run queues on all four Cortex-A76 cores. The desktop becomes a thread like any other.
5. **Process, thread and address space are separate objects** (`Process`, `Thread`, `Mm`) in growable
   tables. `Mm` owns an ordered VMA map with demand paging, file mappings, COW through per-frame
   reference counts, `mprotect` and `munmap`.
6. **Reuse proven code.** `smoltcp` replaces the hand-written TCP/IP stack. The userland is a
   distribution (Alpine first: musl, busybox, `apk`), not a home-made one.
7. **GUI programs** connect over a Wayland socket (`wl_shm`, `xdg_shell`) served by our compositor.

## Consequences

Kept: the window manager, compositor, fonts, icons, image decoders, Settings, Files, the signed package
index, ext2 with its fsck oracle, and the host tests around them. Replaced: `sched/`, `memory/process_vmem.rs`,
`net/` below the socket layer, `ipc/` entry points, and drivers written for hardware the Pi 5 does not have.

Order: K1 high-half kernel, K2 scheduler and blocking, K3 `Mm`, K4 syscall table, K5 VFS and page cache,
K6 sockets, K7 Alpine userland, K8 Wayland and the browser. Master boots and passes the harness after each step.

Proof per step is a real program: a stock static musl binary (K4), `busybox sh` with pipes and job control
(K5), `apk add python3` (K7), a stock browser rendering a page and `ffmpeg` playing a clip (K8).
