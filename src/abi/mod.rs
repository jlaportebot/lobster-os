//! Linux arm64 System Call ABI (`src/abi/*`).
//!
//! Provides generated Linux arm64 syscall numbers (`nr`), errno codes and
//! restart rules (`errno`), `#[repr(C)]` UAPI layouts verified against the
//! host Pi 5 Linux headers (`types`), the typed dispatch table (`table`), and
//! thin handler modules for all 7 syscall groups.

pub mod epoll;
pub mod errno;
pub mod eventfd;
pub mod files;
pub mod futex;
pub mod nr;
pub mod pipe;
pub mod proc;
pub mod procfs;
pub mod pty;
pub mod signal;
pub mod sys;
pub mod table;
pub mod tty;
pub mod types;
pub mod vdso;
pub mod wait;

use self::errno::Errno;
use self::nr::MAX_SYSCALL_NR;
use self::table::{dispatch_from_table, SyscallCtx, SyscallEntry};

/// Build the full Linux arm64 syscall dispatch table.
#[must_use]
pub fn build_table() -> [Option<SyscallEntry>; MAX_SYSCALL_NR] {
    let mut table = [None; MAX_SYSCALL_NR];
    files::register(&mut table);
    proc::register(&mut table);
    signal::register(&mut table);
    wait::register(&mut table);
    sys::register(&mut table);
    table
}

/// Dispatch a Linux arm64 syscall by number through the default table.
pub fn dispatch(ctx: &mut SyscallCtx, nr: usize, args: [u64; 6]) -> Result<u64, Errno> {
    let table = build_table();
    dispatch_from_table(&table, ctx, nr, args)
}

#[cfg(test)]
mod tests {
    use super::errno::{resolve_restart, Errno, RestartAction};
    use super::files::{validate_dup3_flags, validate_open_flags, O_CLOEXEC};
    use super::nr::*;
    use super::proc::{parse_futex_op, FUTEX_PRIVATE_FLAG, FUTEX_WAIT, FUTEX_WAKE};
    use super::table::{format_missing_syscalls, format_trace_line, reset_missing_syscalls};
    use super::types::hwcap;
    use super::vdso::{RT_SIGRETURN_TRAMPOLINE, VDSO_SYMBOLS};
    use super::*;

    #[test]
    fn generated_arm64_syscall_numbers_match_linux() {
        assert_eq!(SYS_OPENAT, 56);
        assert_eq!(SYS_CLOSE, 57);
        assert_eq!(SYS_READ, 63);
        assert_eq!(SYS_WRITE, 64);
        assert_eq!(SYS_EXIT, 93);
        assert_eq!(SYS_EXIT_GROUP, 94);
        assert_eq!(SYS_FUTEX, 98);
        assert_eq!(SYS_CLONE, 220);
        assert_eq!(SYS_EXECVE, 221);
        assert_eq!(SYS_MMAP, 222);
        assert_eq!(SYS_WAIT4, 260);
        assert_eq!(SYS_CLONE3, 435);
        assert_eq!(LOBSTER_SYSCALL_BASE, 0x1000);
    }

    #[test]
    fn unknown_syscall_returns_enosys_and_records_counter() {
        reset_missing_syscalls();
        let mut ctx = SyscallCtx::new(42, 42, "busybox");
        let res = dispatch(&mut ctx, 469, [0; 6]);
        assert_eq!(res, Err(Errno::ENOSYS));
        let text = format_missing_syscalls();
        assert!(text.contains("469 "));
        assert!(text.contains(" 1\n"));
    }

    #[test]
    fn unknown_flags_return_einval() {
        assert_eq!(validate_open_flags(1 << 40), Err(Errno::EINVAL));
        assert_eq!(validate_dup3_flags(1 << 30), Err(Errno::EINVAL));
        assert_eq!(validate_dup3_flags(O_CLOEXEC), Ok(()));
        assert_eq!(
            parse_futex_op(FUTEX_WAIT | FUTEX_PRIVATE_FLAG),
            Ok(FUTEX_WAIT)
        );
        assert_eq!(
            parse_futex_op(FUTEX_WAKE | FUTEX_PRIVATE_FLAG),
            Ok(FUTEX_WAKE)
        );
        assert_eq!(parse_futex_op(99), Err(Errno::EINVAL));
    }

    #[test]
    fn erestartsys_obeys_sa_restart() {
        assert_eq!(
            resolve_restart(Errno::ERESTARTSYS, true),
            RestartAction::Restart
        );
        assert_eq!(
            resolve_restart(Errno::ERESTARTSYS, false),
            RestartAction::Return(Errno::EINTR)
        );
        assert_eq!(
            resolve_restart(Errno::ERESTARTNOINTR, false),
            RestartAction::Restart
        );
    }

    #[test]
    fn cortex_a76_hwcap_excludes_sve_pac_bti() {
        assert_ne!(hwcap::CORTEX_A76 & hwcap::ATOMICS, 0);
        assert_ne!(hwcap::CORTEX_A76 & hwcap::CRC32, 0);
        assert_ne!(hwcap::CORTEX_A76 & hwcap::ASIMDDP, 0);
        assert_eq!(hwcap::CORTEX_A76 & hwcap::SVE, 0);
        assert_eq!(hwcap::CORTEX_A76 & hwcap::PACA, 0);
        assert_eq!(hwcap::CORTEX_A76 & hwcap::PACG, 0);
        assert_eq!(hwcap::CORTEX_A76_2, 0);
    }

    #[test]
    fn trace_line_and_vdso_exports_are_valid() {
        let line = format_trace_line(7, "getpid", [0; 6], [table::ArgKind::None; 6], Ok(7));
        assert_eq!(line, "[pid 7] getpid() = 7");
        assert!(VDSO_SYMBOLS.contains(&"__kernel_clock_gettime"));
        assert!(VDSO_SYMBOLS.contains(&"__kernel_rt_sigreturn"));
        assert_eq!(RT_SIGRETURN_TRAMPOLINE[1], 0xD400_0001);
    }

    #[test]
    fn getpid_and_gettid_return_context_ids() {
        let mut ctx = SyscallCtx::new(123, 456, "init");
        assert_eq!(dispatch(&mut ctx, SYS_GETPID, [0; 6]), Ok(123));
        assert_eq!(dispatch(&mut ctx, SYS_GETTID, [0; 6]), Ok(456));
    }

    #[test]
    fn futex_wait_wake_bitset_and_requeue() {
        use super::futex::{FutexKey, FutexTable};
        use super::proc::{FUTEX_BITSET_MATCH_ANY, FUTEX_PRIVATE_FLAG};

        let table = FutexTable::new();
        assert_eq!(
            FutexKey::new(1, 0x1002, FUTEX_PRIVATE_FLAG),
            Err(Errno::EINVAL)
        );
        let k1 =
            FutexKey::new(1, 0x1000, FUTEX_PRIVATE_FLAG).unwrap_or(FutexKey { space: 0, addr: 0 });
        let k2 =
            FutexKey::new(1, 0x2000, FUTEX_PRIVATE_FLAG).unwrap_or(FutexKey { space: 0, addr: 0 });
        assert_eq!(table.enqueue_if_eq(k1, 10, 5, 6, 0x1), Err(Errno::EAGAIN));
        assert_eq!(table.enqueue_if_eq(k1, 10, 5, 5, 0x1), Ok(()));
        assert_eq!(table.enqueue_if_eq(k1, 20, 5, 5, 0x2), Ok(()));
        assert_eq!(table.wake(k1, 1, 0x2), Ok(alloc::vec![20]));
        assert_eq!(
            table.requeue(k1, k2, 0, 1, Some((5, 5))),
            Ok((alloc::vec![], 1))
        );
        assert_eq!(table.waiter_count(k1), 0);
        assert_eq!(table.waiter_count(k2), 1);
        assert_eq!(
            table.wake(k2, 1, FUTEX_BITSET_MATCH_ANY),
            Ok(alloc::vec![10])
        );
    }

    #[test]
    fn pipe_buffer_roundtrip_epipe_and_eof() {
        use super::pipe::PipeBuffer;

        let mut p = PipeBuffer::new(true);
        assert_eq!(p.capacity(), wait::DEFAULT_PIPE_CAPACITY);
        assert_eq!(p.write(b"hello"), Ok(5));
        assert_eq!(p.available(), 5);
        let mut buf = [0_u8; 8];
        assert_eq!(p.read(&mut buf), Ok(5));
        assert_eq!(&buf[..5], b"hello");
        assert_eq!(p.read(&mut buf), Err(Errno::EAGAIN));
        p.close_writer();
        assert_eq!(p.read(&mut buf), Ok(0));
        p.close_reader();
        assert_eq!(p.write(b"x"), Err(Errno::EPIPE));
    }

    #[test]
    fn eventfd_normal_and_semaphore_modes() {
        use super::eventfd::EventFd;

        let mut e = EventFd::new(0, false, true);
        assert_eq!(e.read(), Err(Errno::EAGAIN));
        assert_eq!(e.write(u64::MAX), Err(Errno::EINVAL));
        assert_eq!(e.write(5), Ok(()));
        assert_eq!(e.read(), Ok(5));
        assert_eq!(e.value(), 0);

        let mut s = EventFd::new(2, true, true);
        assert_eq!(s.read(), Ok(1));
        assert_eq!(s.value(), 1);
    }

    #[test]
    fn epoll_level_edge_and_oneshot() {
        use super::epoll::{
            EpollTable, EPOLLET, EPOLLIN, EPOLLONESHOT, EPOLL_CTL_ADD, EPOLL_CTL_DEL, EPOLL_CTL_MOD,
        };
        use super::types::EpollEvent;

        let mut ep = EpollTable::new();
        let ev = EpollEvent {
            events: EPOLLIN | EPOLLET,
            _pad: 0,
            data: 7,
        };
        assert_eq!(ep.ctl(EPOLL_CTL_ADD, 3, Some(ev)), Ok(()));
        assert_eq!(ep.ctl(EPOLL_CTL_ADD, 3, Some(ev)), Err(Errno::EEXIST));
        assert_eq!(ep.collect_ready(4, |_| EPOLLIN).len(), 1);
        assert_eq!(ep.collect_ready(4, |_| EPOLLIN).len(), 0);
        assert_eq!(ep.collect_ready(4, |_| 0).len(), 0);
        assert_eq!(ep.collect_ready(4, |_| EPOLLIN).len(), 1);

        let os = EpollEvent {
            events: EPOLLIN | EPOLLONESHOT,
            _pad: 0,
            data: 9,
        };
        assert_eq!(ep.ctl(EPOLL_CTL_MOD, 3, Some(os)), Ok(()));
        assert_eq!(ep.collect_ready(4, |_| EPOLLIN).len(), 1);
        assert_eq!(ep.collect_ready(4, |_| EPOLLIN).len(), 0);
        assert_eq!(ep.ctl(EPOLL_CTL_DEL, 3, None), Ok(()));
    }

    #[test]
    fn pty_canonical_winsize_and_chardevs() {
        use super::pty::{chardev_read, chardev_write, PtyPair};
        use super::types::Winsize;

        let mut pty = PtyPair::new();
        assert!(pty.set_winsize(Winsize {
            ws_row: 40,
            ws_col: 120,
            ws_xpixel: 0,
            ws_ypixel: 0,
        }));
        assert!(!pty.set_winsize(Winsize {
            ws_row: 40,
            ws_col: 120,
            ws_xpixel: 0,
            ws_ypixel: 0,
        }));
        pty.master_write(b"ab\x7fc");
        let mut buf = [0_u8; 8];
        assert_eq!(pty.slave_read(&mut buf), 0);
        pty.master_write(b"\n");
        assert_eq!(pty.slave_read(&mut buf), 3);
        assert_eq!(&buf[..3], b"ac\n");

        assert_eq!(chardev_read("null", &mut buf), Ok(0));
        assert_eq!(chardev_read("zero", &mut buf), Ok(8));
        assert_eq!(chardev_write("full", b"x"), Err(Errno::ENOSPC));
    }

    #[test]
    fn vdso_image_is_valid_aarch64_elf64() {
        use super::vdso::{build_vdso_image, is_valid_aarch64_elf, VDSO_PAGE_SIZE, VDSO_SYMBOLS};

        let img = build_vdso_image();
        assert_eq!(img.len(), VDSO_PAGE_SIZE);
        assert!(is_valid_aarch64_elf(&img));
        for sym in VDSO_SYMBOLS {
            assert!(img.windows(sym.len()).any(|w| w == sym.as_bytes()));
        }
    }

    #[test]
    fn rt_signal_queue_orders_rt_signals_and_respects_mask() {
        use super::signal::{RtSignalQueue, SIGINT, SIGRTMIN};
        use super::types::SigInfo;

        let mut q = RtSignalQueue::new();
        assert_eq!(
            q.enqueue(SigInfo {
                si_signo: 0,
                ..SigInfo::default()
            }),
            Err(Errno::EINVAL)
        );
        assert_eq!(
            q.enqueue(SigInfo {
                si_signo: SIGINT,
                ..SigInfo::default()
            }),
            Ok(())
        );
        assert_eq!(
            q.enqueue(SigInfo {
                si_signo: SIGRTMIN,
                si_code: 1,
                ..SigInfo::default()
            }),
            Ok(())
        );
        assert_eq!(
            q.enqueue(SigInfo {
                si_signo: SIGRTMIN,
                si_code: 2,
                ..SigInfo::default()
            }),
            Ok(())
        );
        assert_eq!(q.rt_len(), 2);

        let block_int = 1_u64 << (SIGINT - 1);
        let first_rt = q.dequeue_unblocked(block_int);
        assert_eq!(first_rt.map(|s| s.si_code), Some(1));
        let second_rt = q.dequeue_unblocked(block_int);
        assert_eq!(second_rt.map(|s| s.si_code), Some(2));
        let sigint = q.dequeue_unblocked(0);
        assert_eq!(sigint.map(|s| s.si_signo), Some(SIGINT));
    }
}
