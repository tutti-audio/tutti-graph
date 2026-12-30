//! The MIDI packets the checks' own tests give a node.

use tutti_events::Timed;
use tutti_graph_contract::Shape;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi2::{Attribute, ChannelVoice, Velocity};
use tutti_ump::{Address, Message, Ump};
use tutti_units::Samples;

/// The audio ports of a node that reads events only.
pub(crate) const EVENTS_ONLY: Shape = Shape {
    signals: 0,
    controls: 0,
};

/// `event` at `frame` of the script.
#[must_use]
pub(crate) fn timed(frame: u64, event: Ump) -> Timed<Ump> {
    let frame = usize::try_from(frame).unwrap_or(usize::MAX);
    Timed::new(Samples::new(frame), event)
}

/// The packet of a MIDI 2.0 channel voice message to `address`.
#[must_use]
pub(crate) fn midi2_ump(address: Address, message: ChannelVoice) -> Ump {
    Message::Midi2ChannelVoice(address, message).into()
}

/// The first channel of the first Group, which the messages below are sent to.
#[must_use]
pub(crate) fn first_address() -> Address {
    Address::from(tutti_ump::midi1::MidiChannel::MIN)
}

/// The Note Number `key`.
///
/// # Panics
///
/// When `key` is past 127.
#[must_use]
pub(crate) fn note_number(key: u8) -> NoteNumber {
    NoteNumber::new(key).expect("a Note Number is at most 127")
}

/// A MIDI 2.0 Note On of `key` at the 16-bit `velocity`.
#[must_use]
pub(crate) fn note_on(note: u8, velocity: u16) -> ChannelVoice {
    ChannelVoice::NoteOn {
        note: note_number(note),
        velocity: Velocity::new(velocity),
        attribute: Attribute::NoAttributeData,
    }
}

/// A MIDI 2.0 Note Off of `key`.
#[must_use]
pub(crate) fn note_off(note: u8) -> ChannelVoice {
    ChannelVoice::NoteOff {
        note: note_number(note),
        velocity: Velocity::CENTER,
        attribute: Attribute::NoAttributeData,
    }
}
