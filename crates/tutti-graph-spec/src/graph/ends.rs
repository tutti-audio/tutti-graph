//! What a declaration says about the ends of a wire: whether a port exists, its channel map, and the
//! name of a missing one.

use super::EditError;
use crate::wire::NodeKey;
use tutti_buffers::ChannelMap;
use tutti_graph_node::{
    AudioInput, AudioSink, AudioSource, Declaration, EventSink, EventSource, PortIndex, PortKind,
};
use tutti_units::Latency;

/// The channel map of the audio source `end`, or `None` if the node has no such port.
pub(crate) fn audio_source_map(declaration: &Declaration, end: AudioSource) -> Option<&ChannelMap> {
    match end {
        AudioSource::Output(port) => declaration.audio_outputs().get(port),
        AudioSource::Mut(port) => declaration.audio_muts().get(port),
    }
}

/// The channel map of the audio sink `end`, or `None` if the node has no such port.
pub(crate) fn audio_sink_map(declaration: &Declaration, end: AudioSink) -> Option<&ChannelMap> {
    match end {
        AudioSink::Input(port) => declaration.audio_inputs().get(port),
        AudioSink::Mut(port) => declaration.audio_muts().get(port),
    }
}

/// Whether the node has the event source `end`.
pub(crate) fn has_event_source(declaration: &Declaration, end: EventSource) -> bool {
    match end {
        EventSource::Output(port) => declaration.event_outputs().get(port).is_some(),
        EventSource::Mut(port) => declaration.event_muts().get(port).is_some(),
    }
}

/// Whether the node has the event sink `end`.
pub(crate) fn has_event_sink(declaration: &Declaration, end: EventSink) -> bool {
    match end {
        EventSink::Input(port) => declaration.event_inputs().get(port).is_some(),
        EventSink::Mut(port) => declaration.event_muts().get(port).is_some(),
    }
}

/// Every audio sink of a node and its map: its audio inputs, then its in-place audio ports.
pub(crate) fn audio_sinks(
    declaration: &Declaration,
) -> impl Iterator<Item = (AudioSink, &ChannelMap)> + '_ {
    let inputs = declaration
        .audio_inputs()
        .iter()
        .map(|(port, map)| (AudioSink::Input(port), map));
    let muts = declaration
        .audio_muts()
        .iter()
        .map(|(port, map)| (AudioSink::Mut(port), map));
    inputs.chain(muts)
}

/// Every event sink of a node: its event inputs, then its in-place event ports.
pub(crate) fn event_sinks(declaration: &Declaration) -> impl Iterator<Item = EventSink> + '_ {
    let inputs = declaration
        .event_inputs()
        .iter()
        .map(|(port, ())| EventSink::Input(port));
    let muts = declaration
        .event_muts()
        .iter()
        .map(|(port, _)| EventSink::Mut(port));
    inputs.chain(muts)
}

/// Every event source of a node: its event outputs, then its in-place event ports.
pub(crate) fn event_sources(declaration: &Declaration) -> impl Iterator<Item = EventSource> + '_ {
    let outputs = declaration
        .event_outputs()
        .iter()
        .map(|(port, _)| EventSource::Output(port));
    let muts = declaration
        .event_muts()
        .iter()
        .map(|(port, _)| EventSource::Mut(port));
    outputs.chain(muts)
}

/// A wire end: the kind and position of the port it names, and how many of that kind its node has.
pub(crate) trait End: Copy {
    /// The kind and position of the port.
    fn port(self) -> (PortKind, usize);
}

impl End for AudioSource {
    fn port(self) -> (PortKind, usize) {
        match self {
            Self::Output(port) => (PortKind::AudioOutput, port.position()),
            Self::Mut(port) => (PortKind::AudioMut, port.position()),
        }
    }
}

impl End for AudioSink {
    fn port(self) -> (PortKind, usize) {
        match self {
            Self::Input(port) => (PortKind::AudioInput, port.position()),
            Self::Mut(port) => (PortKind::AudioMut, port.position()),
        }
    }
}

impl End for EventSource {
    fn port(self) -> (PortKind, usize) {
        match self {
            Self::Output(port) => (PortKind::EventOutput, port.position()),
            Self::Mut(port) => (PortKind::EventMut, port.position()),
        }
    }
}

impl End for EventSink {
    fn port(self) -> (PortKind, usize) {
        match self {
            Self::Input(port) => (PortKind::EventInput, port.position()),
            Self::Mut(port) => (PortKind::EventMut, port.position()),
        }
    }
}

/// The number of ports of `kind` the node has.
fn port_count(declaration: &Declaration, kind: PortKind) -> usize {
    match kind {
        PortKind::AudioInput => declaration.audio_inputs().len(),
        PortKind::AudioOutput => declaration.audio_outputs().len(),
        PortKind::AudioMut => declaration.audio_muts().len(),
        PortKind::EventInput => declaration.event_inputs().len(),
        PortKind::EventOutput => declaration.event_outputs().len(),
        PortKind::EventMut => declaration.event_muts().len(),
    }
}

/// The error for a wire end the node `node` does not have.
pub(crate) fn unknown_port(node: NodeKey, declaration: &Declaration, end: impl End) -> EditError {
    let (port_kind, position) = end.port();
    EditError::UnknownPort {
        node,
        port_kind,
        position,
        port_count: port_count(declaration, port_kind),
    }
}

/// The declaration of an output of channel map `map`, and its one audio input.
pub(crate) fn output_declaration(map: ChannelMap) -> (Declaration, AudioInput) {
    let declaration = Declaration::new(Latency::ZERO)
        .audio_input(map)
        .build()
        .expect("one port is within MAX_PORTS_PER_KIND");
    let [input] = declaration
        .audio_inputs()
        .indices()
        .expect("the declaration of an output has one audio input port");
    (declaration, input)
}
