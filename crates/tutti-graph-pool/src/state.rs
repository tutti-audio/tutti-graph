//! The pool's one word of state.

/// Where the pool is in a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    /// No block runs; the caller may start one.
    Idle,
    /// A block runs; a worker that has not run its epoch may join.
    Running,
    /// The caller has done its share and waits for the workers still inside; none may join.
    Finishing,
    /// The pool is dropped: every worker's `run` returns. Terminal.
    Stopped,
}

/// The state of the broadcast: the phase, the number of the block, and the workers inside it.
///
/// It packs into one `u64`, so each transition is one atomic operation. `epoch` is compared only
/// for equality and wraps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BroadcastState {
    pub(crate) phase: Phase,
    pub(crate) epoch: u32,
    pub(crate) inside: u16,
}

const PHASE_BITS: u64 = 0b11;
const INSIDE_SHIFT: u32 = 2;
const EPOCH_SHIFT: u32 = 32;

/// The word's change for one more worker inside.
pub(crate) const INSIDE_ONE: u64 = 1 << INSIDE_SHIFT;

impl BroadcastState {
    pub(crate) const fn new(phase: Phase, epoch: u32, inside: u16) -> Self {
        Self {
            phase,
            epoch,
            inside,
        }
    }

    pub(crate) const fn pack(self) -> u64 {
        let phase = match self.phase {
            Phase::Idle => 0,
            Phase::Running => 1,
            Phase::Finishing => 2,
            Phase::Stopped => 3,
        };
        phase | (self.inside as u64) << INSIDE_SHIFT | (self.epoch as u64) << EPOCH_SHIFT
    }

    pub(crate) const fn unpack(word: u64) -> Self {
        let phase = match word & PHASE_BITS {
            0 => Phase::Idle,
            1 => Phase::Running,
            2 => Phase::Finishing,
            _ => Phase::Stopped,
        };
        Self {
            phase,
            #[allow(clippy::cast_possible_truncation)]
            inside: (word >> INSIDE_SHIFT) as u16,
            #[allow(clippy::cast_possible_truncation)]
            epoch: (word >> EPOCH_SHIFT) as u32,
        }
    }

    /// The same state with `phase`.
    pub(crate) const fn with_phase(self, phase: Phase) -> Self {
        Self { phase, ..self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_round_trips_every_field() {
        for phase in [
            Phase::Idle,
            Phase::Running,
            Phase::Finishing,
            Phase::Stopped,
        ] {
            for (epoch, inside) in [(0, 0), (1, 1), (u32::MAX, u16::MAX), (0xdead_beef, 0x1234)] {
                let state = BroadcastState::new(phase, epoch, inside);
                assert_eq!(BroadcastState::unpack(state.pack()), state);
            }
        }
    }

    #[test]
    fn one_inside_is_one_step_of_the_word() {
        let state = BroadcastState::new(Phase::Running, 9, 3);
        let next = BroadcastState::unpack(state.pack() + INSIDE_ONE);
        assert_eq!(next, BroadcastState::new(Phase::Running, 9, 4));
        let prev = BroadcastState::unpack(state.pack() - INSIDE_ONE);
        assert_eq!(prev, BroadcastState::new(Phase::Running, 9, 2));
    }
}
