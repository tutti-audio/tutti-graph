//! The pool's one word of state.

/// Where the pool is in a block.
///
/// The discriminant is the phase's two bits in the packed word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Phase {
    /// No block runs; the caller may start one.
    Idle = 0,
    /// A block runs; a worker that has not run its epoch may join.
    Running = 1,
    /// The caller has done its share and waits for the workers still inside; none may join.
    Finishing = 2,
    /// The pool is dropped: every worker's `run` returns. Terminal.
    Stopped = 3,
}

impl Phase {
    /// The phase of the two low bits of `bits`.
    const fn from_bits(bits: u64) -> Self {
        match bits & PHASE_MASK {
            0 => Self::Idle,
            1 => Self::Running,
            2 => Self::Finishing,
            _ => Self::Stopped,
        }
    }

    /// The two bits of the phase.
    const fn to_bits(self) -> u64 {
        self as u64
    }
}

/// The state of the broadcast: the phase, the number of the block, and the workers inside it.
///
/// It packs into one `u64`, so each transition is one atomic operation: the phase in bits 0 and 1, the
/// workers inside from bit 2 and the epoch from bit 32. `epoch` is compared only for equality and wraps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BroadcastState {
    pub(crate) phase: Phase,
    pub(crate) epoch: u32,
    pub(crate) inside: u16,
}

/// The bits of the phase in the word.
const PHASE_MASK: u64 = 0b11;
const INSIDE_SHIFT: u32 = 2;
const INSIDE_MASK: u64 = 0xffff;
const EPOCH_SHIFT: u32 = 32;
const EPOCH_MASK: u64 = 0xffff_ffff;

/// The word's change for one more worker inside.
pub(crate) const ONE_INSIDE: u64 = 1 << INSIDE_SHIFT;

impl BroadcastState {
    pub(crate) const fn new(phase: Phase, epoch: u32, inside: u16) -> Self {
        Self {
            phase,
            epoch,
            inside,
        }
    }

    pub(crate) const fn pack(self) -> u64 {
        self.phase.to_bits()
            | (self.inside as u64) << INSIDE_SHIFT
            | (self.epoch as u64) << EPOCH_SHIFT
    }

    pub(crate) const fn unpack(word: u64) -> Self {
        Self {
            phase: Phase::from_bits(word),
            #[allow(clippy::cast_possible_truncation)]
            inside: ((word >> INSIDE_SHIFT) & INSIDE_MASK) as u16,
            #[allow(clippy::cast_possible_truncation)]
            epoch: ((word >> EPOCH_SHIFT) & EPOCH_MASK) as u32,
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
        let next = BroadcastState::unpack(state.pack() + ONE_INSIDE);
        assert_eq!(next, BroadcastState::new(Phase::Running, 9, 4));
        let previous = BroadcastState::unpack(state.pack() - ONE_INSIDE);
        assert_eq!(previous, BroadcastState::new(Phase::Running, 9, 2));
    }
}
