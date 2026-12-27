//! The shortcuts that wire main ports: `connect_audio` and `connect_events`.

use tutti_graph::port::{PortKind, PortLabel};
use tutti_graph::{
    ChannelMap, Declaration, EditError, FixedRate, Graph, Io, Node, NodeKey, Port, PrepareContext,
    PrepareError, Processor, Wire,
};

/// A node with these many mono ports of each kind. Its processor does nothing.
#[derive(Clone, Copy, Default)]
struct Shape {
    /// Control inputs, added before the plain audio inputs.
    controls: usize,
    audio_in: usize,
    audio_out: usize,
    audio_in_place: usize,
    event_in: usize,
    event_out: usize,
    event_in_place: usize,
}

struct Idle;

impl Processor<f64> for Idle {
    fn process(&mut self, _: &mut Io<'_, '_, f64>) {}
}

impl Node<f64> for Shape {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let rate = FixedRate::new(4).unwrap();
        let mut ports = Declaration::new();
        for control in 0..self.controls {
            ports.control_input(ChannelMap::MONO, PortLabel::new(control as u64));
        }
        for _ in 0..self.audio_in {
            ports.audio_input(ChannelMap::MONO);
        }
        for _ in 0..self.audio_out {
            ports.audio_output(ChannelMap::MONO);
        }
        for _ in 0..self.audio_in_place {
            ports.audio_in_place(ChannelMap::MONO);
        }
        for _ in 0..self.event_in {
            ports.event_input();
        }
        for _ in 0..self.event_out {
            ports.event_output(rate);
        }
        for _ in 0..self.event_in_place {
            ports.event_in_place(rate);
        }
        Ok((ports, Box::new(Idle)))
    }
}

const SEVERAL: Shape = Shape {
    controls: 0,
    audio_in: 2,
    audio_out: 2,
    audio_in_place: 0,
    event_in: 2,
    event_out: 2,
    event_in_place: 0,
};

fn graph() -> Graph<f64> {
    Graph::<f64>::builder().workers(0).build().unwrap().graph
}

fn wires(graph: &Graph<f64>) -> Vec<Wire> {
    graph.topology().wires().collect()
}

#[test]
fn each_shortcut_wires_the_first_port_of_each_side() {
    let mut graph = graph();
    let [from, to, speaker] = [1, 2, 3].map(NodeKey::new);
    let from_ports = graph.add(from, SEVERAL).unwrap();
    let to_ports = graph.add(to, SEVERAL).unwrap();
    let speaker_in = graph.add_output(speaker, ChannelMap::MONO).unwrap();
    let [out, _] = from_ports.audio_outputs().indices().unwrap();
    let [input, _] = to_ports.audio_inputs().indices().unwrap();
    let [event_out, _] = from_ports.event_outputs().indices().unwrap();
    let [event_in, _] = to_ports.event_inputs().indices().unwrap();

    let audio = graph.connect_audio(from, to).unwrap();
    let events = graph.connect_events(from, to).unwrap();
    let heard = graph.connect_audio(from, speaker).unwrap();

    let expected = [
        Wire::audio(Port::new(from, out), Port::new(to, input)),
        Wire::event(Port::new(from, event_out), Port::new(to, event_in)),
        Wire::audio(Port::new(from, out), speaker_in),
    ];
    assert_eq!([audio, events, heard], expected);
    assert_eq!(wires(&graph).len(), 3);
    for wire in expected {
        assert!(graph.topology().contains_wire(wire), "{wire}");
    }
    assert!(graph.disconnect(audio).unwrap());
}

#[test]
fn an_in_place_port_is_the_main_one() {
    let mut graph = graph();
    let [from, to] = [1, 2].map(NodeKey::new);
    // Each also has plain ports, such as a side input and a second output.
    let in_place = Shape {
        audio_in_place: 1,
        event_in_place: 1,
        ..SEVERAL
    };
    let from_ports = graph.add(from, in_place).unwrap();
    let to_ports = graph.add(to, in_place).unwrap();
    let [out] = from_ports.audio_in_places().indices().unwrap();
    let [input] = to_ports.audio_in_places().indices().unwrap();
    let [event_out] = from_ports.event_in_places().indices().unwrap();
    let [event_in] = to_ports.event_in_places().indices().unwrap();

    assert_eq!(
        graph.connect_audio(from, to).unwrap(),
        Wire::audio(Port::new(from, out), Port::new(to, input)),
    );
    assert_eq!(
        graph.connect_events(from, to).unwrap(),
        Wire::event(Port::new(from, event_out), Port::new(to, event_in)),
    );
}

#[test]
fn a_control_input_is_passed_over() {
    let mut graph = graph();
    let [from, to] = [1, 2].map(NodeKey::new);
    let from_ports = graph.add(from, SEVERAL).unwrap();
    let filter = Shape {
        controls: 2,
        ..SEVERAL
    };
    let to_ports = graph.add(to, filter).unwrap();
    let [out, _] = from_ports.audio_outputs().indices().unwrap();
    let [_, _, signal, _] = to_ports.audio_inputs().indices().unwrap();

    assert_eq!(
        graph.connect_audio(from, to).unwrap(),
        Wire::audio(Port::new(from, out), Port::new(to, signal)),
    );
}

#[test]
fn a_refused_shortcut_names_why_and_changes_nothing() {
    let mut graph = graph();
    let keys = [1, 2, 3, 4, 5, 6, 7].map(NodeKey::new);
    let [a, b, bare, speaker, stereo, absent, oscillator] = keys;
    graph.add(a, SEVERAL).unwrap();
    graph.add(b, SEVERAL).unwrap();
    graph.add(bare, Shape::default()).unwrap();
    // Its audio inputs all move settings.
    let settings_only = Shape {
        controls: 2,
        audio_in: 0,
        ..SEVERAL
    };
    graph.add(oscillator, settings_only).unwrap();
    graph.add_output(speaker, ChannelMap::MONO).unwrap();
    graph.add_output(stereo, ChannelMap::STEREO).unwrap();
    let audio = graph.connect_audio(a, b).unwrap();
    let events = graph.connect_events(a, b).unwrap();
    let before = wires(&graph);

    let no_port = |node, port_kind| Err(EditError::NoMainPort { node, port_kind });
    for (from, to) in [(absent, a), (a, absent)] {
        assert_eq!(
            graph.connect_audio(from, to),
            Err(EditError::UnknownNode(absent))
        );
        assert_eq!(
            graph.connect_events(from, to),
            Err(EditError::UnknownNode(absent))
        );
    }
    assert_eq!(
        graph.connect_audio(speaker, a),
        no_port(speaker, PortKind::AudioOutput)
    );
    assert_eq!(
        graph.connect_audio(a, bare),
        no_port(bare, PortKind::AudioInput)
    );
    assert_eq!(
        graph.connect_audio(a, oscillator),
        no_port(oscillator, PortKind::AudioInput)
    );
    assert_eq!(
        graph.connect_events(bare, a),
        no_port(bare, PortKind::EventOutput)
    );
    assert_eq!(
        graph.connect_events(a, speaker),
        no_port(speaker, PortKind::EventInput)
    );
    assert!(matches!(
        graph.connect_audio(a, stereo),
        Err(EditError::ChannelMismatch { .. })
    ));
    assert_eq!(
        graph.connect_audio(a, b),
        Err(EditError::DuplicateWire(audio))
    );
    assert_eq!(
        graph.connect_events(a, b),
        Err(EditError::DuplicateWire(events))
    );
    assert!(matches!(
        graph.connect_audio(b, a),
        Err(EditError::Cycle(_))
    ));
    assert!(matches!(
        graph.connect_events(b, a),
        Err(EditError::Cycle(_))
    ));
    assert_eq!(wires(&graph), before);
}
