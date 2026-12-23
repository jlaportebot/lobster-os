//! What the status words of the eMMC controller and the SD card mean.
//!
//! No hardware access, so that every way a transfer can fail is host tested.
//! The rule for all of it: only a positively reported success is `Ok`.

/// Why a command or transfer failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmmcError {
    Timeout,
    CrcError,
    BadResponse,
    DataError,
    CardNotReady,
    UnsupportedCard,
    InvalidArgument,
    Busy,
    WriteProtected,
}

/// Interrupt: the command completed.
pub(crate) const INT_CMD_DONE: u32 = 1 << 0;
/// Interrupt: the data transfer completed.
pub(crate) const INT_DATA_DONE: u32 = 1 << 1;
/// Interrupt: the buffer takes one block.
pub(crate) const INT_WRITE_READY: u32 = 1 << 4;
/// Interrupt: the buffer holds one block.
pub(crate) const INT_READ_READY: u32 = 1 << 5;
/// The error summary bit and every error bit, auto CMD12 included.
const INT_ERRORS: u32 = 0xFFFF_8000;
const INT_COMMAND_TIMEOUT: u32 = 1 << 16;
const INT_CRC: u32 = (1 << 17) | (1 << 21);
const INT_BAD_RESPONSE: u32 = (1 << 18) | (1 << 19);
const INT_DATA_TIMEOUT: u32 = 1 << 20;

/// Present state: the data lines are in use.
const STATE_DATA_INHIBIT: u32 = 1 << 1;
/// Present state: a write transfer is active.
const STATE_WRITE_ACTIVE: u32 = 1 << 8;

/// R1 card status: ready to accept data.
const R1_READY_FOR_DATA: u32 = 1 << 8;
/// R1 card status: position and width of the current state field.
const R1_STATE_SHIFT: u32 = 9;
const R1_STATE_MASK: u32 = 0xF;
/// R1 card status: the transfer state, in which programming is complete.
const R1_STATE_TRANSFER: u32 = 4;
/// R1 card status bits that report a failed or rejected operation.
const R1_ERRORS: u32 = 0xFDF9_0000;

/// Fail on any error bit, even next to a completion bit.
pub(crate) fn check_interrupts(irpts: u32) -> Result<(), EmmcError> {
    match irpts & INT_ERRORS {
        0 => Ok(()),
        e if e & (INT_COMMAND_TIMEOUT | INT_DATA_TIMEOUT) != 0 => Err(EmmcError::Timeout),
        e if e & INT_CRC != 0 => Err(EmmcError::CrcError),
        e if e & INT_BAD_RESPONSE != 0 => Err(EmmcError::BadResponse),
        _ => Err(EmmcError::DataError),
    }
}

/// Fail when the card's response says it rejected or failed something.
pub(crate) fn check_r1(status: u32) -> Result<(), EmmcError> {
    match status & R1_ERRORS {
        0 => Ok(()),
        _ => Err(EmmcError::DataError),
    }
}

/// `Some` once the card has programmed everything it accepted.
pub(crate) fn card_ready(status: u32) -> Result<Option<()>, EmmcError> {
    check_r1(status)?;
    let state = (status >> R1_STATE_SHIFT) & R1_STATE_MASK;
    let ready = status & R1_READY_FOR_DATA != 0 && state == R1_STATE_TRANSFER;
    Ok(ready.then_some(()))
}

/// `Some` once the controller no longer drives the data lines.
pub(crate) fn lines_idle(present_state: u32) -> Option<()> {
    (present_state & (STATE_DATA_INHIBIT | STATE_WRITE_ACTIVE) == 0).then_some(())
}

/// Call `step` until it has a result. Running out of time is an error.
pub(crate) fn wait_for<T>(
    mut expired: impl FnMut() -> bool,
    mut step: impl FnMut() -> Result<Option<T>, EmmcError>,
) -> Result<T, EmmcError> {
    loop {
        // Sample the clock first, so a late success is still seen.
        let late = expired();
        if let Some(done) = step()? {
            return Ok(done);
        }
        if late {
            return Err(EmmcError::Timeout);
        }
    }
}

/// The controller's data buffer during one transfer.
pub(crate) trait DataPort {
    fn interrupts(&mut self) -> u32;
    fn acknowledge(&mut self, bits: u32);
    /// Move block number `index` between memory and the buffer.
    fn move_block(&mut self, index: usize);
}

/// Move `blocks` blocks, one for each `ready` event, and wait for the
/// controller to report completion. `Ok` means both happened without an error.
pub(crate) fn data_phase(
    port: &mut impl DataPort,
    blocks: usize,
    ready: u32,
    expired: impl FnMut() -> bool,
) -> Result<(), EmmcError> {
    let mut moved = 0;
    wait_for(expired, || {
        let irpts = port.interrupts();
        check_interrupts(irpts)?;
        if irpts & ready != 0 && moved < blocks {
            port.acknowledge(ready);
            port.move_block(moved);
            moved += 1;
        }
        if irpts & INT_DATA_DONE == 0 {
            return Ok(None);
        }
        if moved < blocks {
            // Completion with data still to move is a short transfer.
            return match irpts & ready {
                0 => Err(EmmcError::DataError),
                _ => Ok(None),
            };
        }
        port.acknowledge(INT_DATA_DONE);
        Ok(Some(()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// Plays back a script of interrupt words; the last one repeats.
    struct Script {
        words: Vec<u32>,
        next: usize,
        moved: Vec<usize>,
    }

    impl DataPort for Script {
        fn interrupts(&mut self) -> u32 {
            let word = self.words[self.next.min(self.words.len() - 1)];
            self.next += 1;
            word
        }
        fn acknowledge(&mut self, _bits: u32) {}
        fn move_block(&mut self, index: usize) {
            self.moved.push(index);
        }
    }

    fn timeout_after(polls: u32) -> impl FnMut() -> bool {
        let mut left = polls;
        move || {
            left = left.saturating_sub(1);
            left == 0
        }
    }

    fn run(words: &[u32], blocks: usize) -> (Result<(), EmmcError>, usize) {
        let mut port = Script {
            words: words.to_vec(),
            next: 0,
            moved: Vec::new(),
        };
        let result = data_phase(&mut port, blocks, INT_WRITE_READY, timeout_after(50));
        (result, port.moved.len())
    }

    #[test]
    fn a_complete_transfer_moves_every_block_once() {
        let ready = INT_WRITE_READY;
        assert_eq!(
            run(&[ready, 0, ready, ready, INT_DATA_DONE], 3),
            (Ok(()), 3)
        );
        assert_eq!(run(&[ready | INT_DATA_DONE], 1), (Ok(()), 1));
    }

    #[test]
    fn no_error_bit_ends_in_ok() {
        for bit in 15..32 {
            let error = 1u32 << bit;
            for words in [
                [INT_WRITE_READY | error, INT_DATA_DONE],
                [INT_WRITE_READY, INT_DATA_DONE | error],
                [INT_WRITE_READY, error],
            ] {
                assert!(run(&words, 1).0.is_err(), "bit {bit}: {words:x?}");
            }
            assert!(check_interrupts(INT_CMD_DONE | error).is_err());
        }
    }

    #[test]
    fn a_missing_completion_or_ready_event_is_a_timeout() {
        assert_eq!(run(&[INT_WRITE_READY, 0], 1).0, Err(EmmcError::Timeout));
        assert_eq!(run(&[0], 1).0, Err(EmmcError::Timeout));
    }

    #[test]
    fn completion_before_all_blocks_moved_is_an_error() {
        let words = [INT_WRITE_READY, INT_DATA_DONE];
        assert_eq!(run(&words, 2), (Err(EmmcError::DataError), 1));
    }

    #[test]
    fn a_rejected_command_response_is_an_error() {
        assert_eq!(check_r1(0x900), Ok(()));
        for bit in [31, 30, 29, 26, 22, 21, 20, 19] {
            assert!(check_r1(1 << bit | 0x900).is_err(), "R1 bit {bit}");
        }
    }

    #[test]
    fn a_flush_fails_on_an_error_or_a_card_that_stays_busy() {
        let transfer = R1_READY_FOR_DATA | (R1_STATE_TRANSFER << R1_STATE_SHIFT);
        assert_eq!(card_ready(transfer), Ok(Some(())));
        assert_eq!(card_ready(7 << R1_STATE_SHIFT), Ok(None));
        assert!(card_ready(transfer | 1 << 19).is_err());
        let busy = wait_for(timeout_after(3), || card_ready(7 << R1_STATE_SHIFT));
        assert_eq!(busy, Err(EmmcError::Timeout));
    }

    #[test]
    fn busy_data_lines_are_not_idle() {
        assert_eq!(lines_idle(STATE_DATA_INHIBIT), None);
        assert_eq!(lines_idle(STATE_WRITE_ACTIVE), None);
        assert_eq!(lines_idle(0), Some(()));
    }
}
