//! The states a thread passes through when it blocks (ADR 0003 step K2). Pure
//! state machine: the callers move threads between queues as it tells them.
//!
//! A sleeper marks itself [`RunState::Sleeping`] *before* it tests its
//! condition. A wake that comes between the test and the switch finds it
//! marked and still on the CPU, and turns it back into a running thread, so
//! the switch that follows keeps it runnable.

/// Where a thread is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunState {
    /// Waiting in a run queue.
    Ready,
    /// On the CPU.
    Running,
    /// Waiting for a wake; on the CPU until it has switched away.
    Sleeping {
        /// A kill ends the sleep.
        interruptible: bool,
    },
    /// Finished; only its stack and table slot remain.
    Exited,
}

/// What a wake did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// The thread was not sleeping.
    Ignored,
    /// It had not switched away yet and simply keeps running.
    Resumed,
    /// It is ready and must go into a run queue.
    Enqueue,
}

/// What to do with the thread that is leaving the CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    /// Put it back into a run queue.
    Requeue,
    /// It sleeps: a wake will bring it back.
    Park,
    /// It has exited.
    Reap,
}

/// The state of one thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Life {
    state: RunState,
    killed: bool,
}

impl Life {
    /// A new thread, waiting in a run queue.
    #[must_use]
    pub const fn ready() -> Self {
        Self::in_state(RunState::Ready)
    }

    /// The thread that is already on the CPU.
    #[must_use]
    pub const fn running() -> Self {
        Self::in_state(RunState::Running)
    }

    const fn in_state(state: RunState) -> Self {
        Self {
            state,
            killed: false,
        }
    }

    /// Where the thread is.
    #[must_use]
    pub const fn state(&self) -> RunState {
        self.state
    }

    /// True once the thread has been told to end.
    #[must_use]
    pub const fn killed(&self) -> bool {
        self.killed
    }

    /// The thread on the CPU is about to test its wake condition.
    pub fn prepare_sleep(&mut self, interruptible: bool) {
        self.state = RunState::Sleeping { interruptible };
    }

    /// The thread on the CPU found it need not sleep after all.
    pub fn cancel_sleep(&mut self) {
        self.state = RunState::Running;
    }

    /// Wake the thread; `on_cpu` says it has not switched away.
    pub fn wake(&mut self, on_cpu: bool) -> Wake {
        if !matches!(self.state, RunState::Sleeping { .. }) {
            return Wake::Ignored;
        }
        if on_cpu {
            self.state = RunState::Running;
            Wake::Resumed
        } else {
            self.state = RunState::Ready;
            Wake::Enqueue
        }
    }

    /// Tell the thread to end. Only an interruptible sleep is cut short; the
    /// thread sees the flag itself.
    pub fn kill(&mut self, on_cpu: bool) -> Wake {
        self.killed = true;
        match self.state {
            RunState::Sleeping {
                interruptible: true,
            } => self.wake(on_cpu),
            _ => Wake::Ignored,
        }
    }

    /// The thread ends.
    pub fn exit(&mut self) {
        self.state = RunState::Exited;
    }

    /// The thread is leaving the CPU, by its own call or by preemption.
    pub fn switch_out(&mut self) -> Leave {
        match self.state {
            RunState::Running | RunState::Ready => {
                self.state = RunState::Ready;
                Leave::Requeue
            }
            RunState::Sleeping { .. } => Leave::Park,
            RunState::Exited => Leave::Reap,
        }
    }

    /// The thread was picked from a run queue.
    pub fn switch_in(&mut self) {
        self.state = RunState::Running;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERRUPTIBLE: RunState = RunState::Sleeping {
        interruptible: true,
    };

    #[test]
    fn a_wake_before_the_switch_keeps_the_thread_runnable() {
        let mut life = Life::running();
        life.prepare_sleep(false);
        assert_eq!(life.wake(true), Wake::Resumed);
        assert_eq!(life.switch_out(), Leave::Requeue);
    }

    #[test]
    fn a_wake_after_the_switch_enqueues_once() {
        let mut life = Life::running();
        life.prepare_sleep(false);
        assert_eq!(life.switch_out(), Leave::Park);
        assert_eq!(life.wake(false), Wake::Enqueue);
        assert_eq!(life.wake(false), Wake::Ignored);
        life.switch_in();
        assert_eq!(life.state(), RunState::Running);
    }

    #[test]
    fn a_wake_of_a_thread_that_does_not_sleep_is_ignored() {
        for mut life in [Life::ready(), Life::running()] {
            assert_eq!(life.wake(false), Wake::Ignored);
        }
    }

    #[test]
    fn a_kill_cuts_an_interruptible_sleep_short() {
        let mut life = Life::running();
        life.prepare_sleep(true);
        assert_eq!(life.state(), INTERRUPTIBLE);
        life.switch_out();
        assert_eq!(life.kill(false), Wake::Enqueue);
        assert!(life.killed());
    }

    #[test]
    fn a_kill_leaves_an_uninterruptible_sleeper_asleep() {
        let mut life = Life::running();
        life.prepare_sleep(false);
        life.switch_out();
        assert_eq!(life.kill(false), Wake::Ignored);
        assert!(life.killed());
        assert_eq!(life.wake(false), Wake::Enqueue);
    }

    #[test]
    fn a_kill_before_the_sleep_stays_visible() {
        let mut life = Life::running();
        assert_eq!(life.kill(true), Wake::Ignored);
        life.prepare_sleep(true);
        assert!(life.killed());
    }

    #[test]
    fn an_exited_thread_is_reaped_and_never_woken() {
        let mut life = Life::running();
        life.exit();
        assert_eq!(life.switch_out(), Leave::Reap);
        assert_eq!(life.wake(false), Wake::Ignored);
    }
}
