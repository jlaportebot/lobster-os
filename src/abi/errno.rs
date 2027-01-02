//! Linux arm64 errno codes and restart semantics.

/// A Linux errno value (stored as a positive code internally).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Errno(pub i32);

impl Errno {
    pub const EPERM: Self = Self(1);
    pub const ENOENT: Self = Self(2);
    pub const ESRCH: Self = Self(3);
    pub const EINTR: Self = Self(4);
    pub const EIO: Self = Self(5);
    pub const ENXIO: Self = Self(6);
    pub const E2BIG: Self = Self(7);
    pub const ENOEXEC: Self = Self(8);
    pub const EBADF: Self = Self(9);
    pub const ECHILD: Self = Self(10);
    pub const EAGAIN: Self = Self(11);
    pub const EWOULDBLOCK: Self = Self::EAGAIN;
    pub const ENOMEM: Self = Self(12);
    pub const EACCES: Self = Self(13);
    pub const EFAULT: Self = Self(14);
    pub const EBUSY: Self = Self(16);
    pub const EEXIST: Self = Self(17);
    pub const EXDEV: Self = Self(18);
    pub const ENODEV: Self = Self(19);
    pub const ENOTDIR: Self = Self(20);
    pub const EISDIR: Self = Self(21);
    pub const EINVAL: Self = Self(22);
    pub const ENFILE: Self = Self(23);
    pub const EMFILE: Self = Self(24);
    pub const ENOTTY: Self = Self(25);
    pub const ETXTBSY: Self = Self(26);
    pub const EFBIG: Self = Self(27);
    pub const ENOSPC: Self = Self(28);
    pub const ESPIPE: Self = Self(29);
    pub const EROFS: Self = Self(30);
    pub const EMLINK: Self = Self(31);
    pub const EPIPE: Self = Self(32);
    pub const EDOM: Self = Self(33);
    pub const ERANGE: Self = Self(34);
    pub const EDEADLK: Self = Self(35);
    pub const ENAMETOOLONG: Self = Self(36);
    pub const ENOLCK: Self = Self(37);
    pub const ENOSYS: Self = Self(38);
    pub const ENOTEMPTY: Self = Self(39);
    pub const ELOOP: Self = Self(40);
    pub const ENODATA: Self = Self(61);
    pub const EPROTO: Self = Self(71);
    pub const EOVERFLOW: Self = Self(75);
    pub const EMSGSIZE: Self = Self(90);
    pub const EOPNOTSUPP: Self = Self(95);
    pub const EAFNOSUPPORT: Self = Self(97);
    pub const EADDRINUSE: Self = Self(98);
    pub const ECONNRESET: Self = Self(104);
    pub const ENOBUFS: Self = Self(105);
    pub const ETIMEDOUT: Self = Self(110);
    pub const ECONNREFUSED: Self = Self(111);
    pub const EINPROGRESS: Self = Self(115);
    pub const ESTALE: Self = Self(116);
    pub const ECANCELED: Self = Self(125);
    pub const EOWNERDEAD: Self = Self(130);
    pub const ENOTRECOVERABLE: Self = Self(131);

    /// Internal kernel signal-restart code; never exposed directly to EL0.
    pub const ERESTARTSYS: Self = Self(512);
    /// Internal restart code that does not depend on `SA_RESTART`.
    pub const ERESTARTNOINTR: Self = Self(513);

    /// Raw positive errno code.
    #[must_use]
    pub const fn code(self) -> i32 {
        self.0
    }

    /// Encode as the negative `i64` returned by Linux syscalls.
    #[must_use]
    pub const fn to_neg_i64(self) -> i64 {
        -(self.0 as i64)
    }

    /// Encode as the negative `u64` placed in `x0` on EL0 return.
    #[must_use]
    pub const fn to_neg_u64(self) -> u64 {
        self.to_neg_i64() as u64
    }
}

/// Convert a syscall result into the raw `x0` return register value.
#[must_use]
pub const fn result_to_u64(res: Result<u64, Errno>) -> u64 {
    match res {
        Ok(val) => val,
        Err(err) => err.to_neg_u64(),
    }
}

/// Action to take on EL0 return when a syscall returned `-ERESTARTSYS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartAction {
    /// Re-execute the trapping `svc` instruction (`ELR_EL1 -= 4`).
    Restart,
    /// Return the given errno in `x0`.
    Return(Errno),
}

/// Apply the Linux arm64 restart rule on return to EL0.
#[must_use]
pub const fn resolve_restart(err: Errno, has_sa_restart: bool) -> RestartAction {
    match err.0 {
        512 if has_sa_restart => RestartAction::Restart,
        512 => RestartAction::Return(Errno::EINTR),
        513 => RestartAction::Restart,
        _ => RestartAction::Return(err),
    }
}
