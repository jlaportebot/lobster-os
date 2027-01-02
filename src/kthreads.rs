//! The threads that do what the main loop did (ADR 0003 step K2). Each sleeps
//! until it has work: nothing here runs on a fixed loop.
//!
//! The boot thread becomes the console thread: the serial shell and, until
//! programs are threads, every EL0 task.

/// A frame at 60 Hz, counted from the start of the one before.
pub const FRAME_US: u64 = 16_667;
/// Longest the desktop sleeps: cursor blink, clock and toast expiry.
pub const HEARTBEAT_US: u64 = 250_000;

/// How long the desktop sleeps after a frame that started `spent_us` ago:
/// until the next frame is due, or, with nothing to do, until the heartbeat.
/// The first value is the earliest the next frame may start, the second the
/// latest.
#[must_use]
pub const fn frame_sleep(spent_us: u64) -> (u64, u64) {
    (
        FRAME_US.saturating_sub(spent_us),
        HEARTBEAT_US.saturating_sub(spent_us),
    )
}

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
mod run {
    use core::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use core::time::Duration;

    use super::frame_sleep;
    use crate::arch::timer::Timer;
    use crate::sched::policy::Class;
    use crate::sched::wait::{self, WaitQueue};
    use crate::sched::{self, thread};

    static DAMAGE: AtomicBool = AtomicBool::new(true);
    static DESKTOP: WaitQueue = WaitQueue::new();

    /// The input device has no interrupt: how often it is looked at.
    const INPUT_POLL_MS: u64 = 8;
    /// The same once there has been no input for `INPUT_IDLE_US`.
    const INPUT_IDLE_POLL_MS: u64 = 20;
    const INPUT_IDLE_US: u64 = 5_000_000;
    /// The console looks at its programs this often while some exist.
    const CONSOLE_BUSY_MS: u64 = 10;
    /// Otherwise only input wakes it; this bounds reaping and job reports.
    const CONSOLE_IDLE_MS: u64 = 100;
    /// Above everything else that shares the fair class.
    const DESKTOP_NICE: i8 = -10;

    /// Something on screen changed: draw a frame.
    pub fn wake_desktop() {
        if !DAMAGE.swap(true, SeqCst) {
            DESKTOP.wake_all();
        }
    }

    fn frame() {
        let started = Timer::system_time_us();
        DAMAGE.store(false, SeqCst);
        // While another thread is inside a program's system call, keys must
        // not start a command here: there is room for one program at a time.
        if sched::el0_session_live() {
            crate::wm::tick_drawing_only();
        } else {
            crate::wm::tick();
        }
        sched::preempt::note_main_loop_iteration(crate::arch::ArchTimer::uptime_ms());
        crate::display::splash::tick();
        #[cfg(not(feature = "qemu_raspi5b"))]
        crate::drivers::power_mgmt::PowerManager::pet_watchdog();
        let done = Timer::system_time_us();
        crate::wm::frame_probe::record(started, done);
        let (earliest, latest) = frame_sleep(done.saturating_sub(started));
        // Nothing kills this thread.
        let _ = DESKTOP.wait_until_timeout(
            || DAMAGE.load(SeqCst),
            Duration::from_micros(latest),
            false,
        );
        let left = frame_sleep(Timer::system_time_us().saturating_sub(started)).0;
        if left > 0 && earliest > 0 {
            let _ = wait::sleep(Duration::from_micros(left));
        } else {
            // Never monopolize core 0 when a frame overruns (e.g. under TCG
            // or heavy drag) and DAMAGE was re-set during the frame.
            thread::yield_now();
        }
    }

    fn input() {
        let mut last_seen = 0;
        loop {
            let idle = Timer::system_time_us().saturating_sub(last_seen) > INPUT_IDLE_US;
            let pause = if idle {
                INPUT_IDLE_POLL_MS
            } else {
                INPUT_POLL_MS
            };
            let _ = wait::sleep(Duration::from_millis(pause));
            if crate::drivers::qemu_input::has_events() {
                last_seen = Timer::system_time_us();
                wake_desktop();
            }
        }
    }

    fn console() -> ! {
        loop {
            // A command of the Terminal is inside a program's system call on
            // the desktop thread: wait for it to leave.
            if sched::el0_session_live() {
                let _ = wait::sleep(Duration::from_millis(CONSOLE_BUSY_MS));
                continue;
            }
            let ran = sched::run_bg_slices();
            // A slice returns with interrupts masked.
            #[cfg(feature = "qemu_raspi5b")]
            sched::reenable_preempt_irqs();
            sched::reap_zombies();
            crate::shell::poll();
            if ran {
                thread::yield_now();
            } else if !crate::drivers::serial_input::has_line() {
                let pause = if sched::has_bg_tasks() {
                    CONSOLE_BUSY_MS
                } else {
                    CONSOLE_IDLE_MS
                };
                crate::drivers::console_rx::wait_for(Duration::from_millis(pause));
            }
        }
    }

    /// Network housekeeping thread: DHCP lease renewal/rebinding outside IRQ context.
    fn net() {
        loop {
            crate::net::dhcp::lease_tick();
            let _ = wait::sleep(Duration::from_secs(1));
        }
    }

    /// Start the threads; the caller goes on as the console thread.
    pub fn start() -> ! {
        let desktop = thread::spawn("desktop", Class::Fair, DESKTOP_NICE, || loop {
            frame();
        });
        assert!(desktop.is_some(), "no memory for the desktop thread");
        assert!(
            thread::spawn("input", Class::Realtime, 0, input).is_some(),
            "no memory for the input thread"
        );
        assert!(
            thread::spawn("net", Class::Fair, 0, net).is_some(),
            "no memory for the net thread"
        );
        console()
    }
}

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
pub use run::{start, wake_desktop};

/// Without threads nothing sleeps, so nothing needs waking.
#[cfg(not(all(target_arch = "aarch64", not(feature = "std"))))]
pub fn wake_desktop() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_frame_is_timed_from_the_start_of_the_last() {
        assert_eq!(frame_sleep(6_000), (10_667, 244_000));
    }

    #[test]
    fn a_slow_frame_is_followed_at_once() {
        assert_eq!(frame_sleep(20_000).0, 0);
        assert_eq!(frame_sleep(300_000), (0, 0));
    }
}
