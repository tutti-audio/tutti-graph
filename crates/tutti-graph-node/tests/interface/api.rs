//! R42, R45, R46, R84, R85: the API surface, read from the source of the crate. What a type does not
//! offer cannot be observed by running code, so the absence of a function is the one thing these
//! tests read.

use std::collections::{BTreeMap, BTreeSet};

const IO: &str = include_str!("../../src/io.rs");
const NODE: &str = include_str!("../../src/node.rs");
const SOURCES: [&str; 7] = [
    include_str!("../../src/continuity.rs"),
    include_str!("../../src/work.rs"),
    include_str!("../../src/declaration.rs"),
    IO,
    NODE,
    include_str!("../../src/port.rs"),
    include_str!("../../src/lib.rs"),
];

/// The public function names of each `impl` block of `source` that starts in column 0, by its
/// header line. An absent function cannot be observed by running code, so the surface is read.
fn public_fns(source: &str) -> BTreeMap<&str, BTreeSet<&str>> {
    let mut impls: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut current: Option<&str> = None;
    for line in source.lines() {
        if line.starts_with("impl") && line.ends_with('{') {
            current = Some(line);
            impls.entry(line).or_default();
        } else if line == "}" {
            current = None;
        } else if let Some(header) = current {
            let rest = line
                .trim_start()
                .strip_prefix("pub const fn ")
                .or_else(|| line.trim_start().strip_prefix("pub fn "));
            if let Some(rest) = rest {
                let name = &rest[..rest.find(['(', '<']).unwrap()];
                impls.get_mut(header).unwrap().insert(name);
            }
        }
    }
    impls
}

/// The public functions of the one `impl` block of `source` whose header is `header`.
fn impl_public_fns<'s>(source: &'s str, header: &str) -> BTreeSet<&'s str> {
    public_fns(source)
        .into_iter()
        .find(|(h, _)| *h == header)
        .unwrap_or_else(|| panic!("no {header}"))
        .1
}

fn name_set<const N: usize>(names: [&'static str; N]) -> BTreeSet<&'static str> {
    names.into()
}

#[test]
fn io_gives_the_output_frame_whether_it_follows_on_the_ports_and_the_silence_reports_and_nothing_else()
 {
    let io = impl_public_fns(IO, "impl<'a, 'b, F: Float> Io<'a, 'b, F> {");
    assert_eq!(
        io,
        name_set([
            "new",
            "block_frames",
            "output_frame",
            "output_follows_on",
            "audio",
            "audio_input",
            "audio_output",
            "audio_block",
            "audio_in_place",
            "event_input",
            "event_output",
            "event_in_place",
            "audio_input_is_silent",
            "audio_in_place_is_silent",
            "silence_audio_output",
            "rest_audio",
            "report_idle"
        ])
    );
}

#[test]
fn the_audio_inputs_outputs_port_views_and_the_time_offer_what_a_processor_and_the_renderer_need() {
    assert_eq!(
        impl_public_fns(IO, "impl<'b, F: Float> AudioInputs<'_, 'b, F> {"),
        name_set(["len", "is_empty", "get", "is_silent", "iter"])
    );
    assert_eq!(
        impl_public_fns(IO, "impl<'b, F: Float> AudioOutputs<'_, 'b, F> {"),
        name_set(["len", "is_empty", "get_mut", "iter_mut"])
    );
    assert_eq!(
        impl_public_fns(IO, "impl<'b, F: Float> PortViews<'b, F> {"),
        name_set([
            "new",
            "push_audio_input",
            "push_audio_output",
            "push_event_input",
            "push_event_output",
            "push_audio_in_place",
            "push_event_in_place",
            "set_rest_slots",
            "audio_output_silent_flags",
            "has_reported_idle"
        ])
    );
    assert_eq!(
        impl_public_fns(IO, "impl OutputFrame {"),
        name_set(["new", "following", "block_start", "frame"])
    );
}

#[test]
fn io_has_no_loss_counter_and_no_log() {
    for needle in ["count_lost", "fn log", "tracing", "println!"] {
        assert!(!IO.contains(needle), "{needle}");
    }
}

#[test]
fn the_processor_trait_has_process_and_defaulted_end_release_wakes_and_adopted() {
    let start = NODE.find("pub trait Processor<F: Float>: Send {").unwrap();
    let body = &NODE[start..];
    let body = &body[..body.find("\n}\n").unwrap()];
    let methods: Vec<&str> = body
        .lines()
        .filter(|l| l.trim_start().starts_with("fn "))
        .collect();
    // `process` is the one method a node must write; `end`, `release`, `wakes` and `adopted` have
    // bodies, so they are optional.
    assert_eq!(methods.len(), 5, "{methods:?}");
    assert!(methods[0].contains("fn process(&mut self, io: &mut Io<'_, '_, F>);"));
    assert!(methods[1].contains("fn end(&mut self, io: &mut Io<'_, '_, F>) {"));
    assert!(methods[2].contains("fn release(&mut self, port: EventOutput"));
    assert!(
        methods[3]
            .contains("fn wakes(&mut self, output_frame: Frame, block_frames: Samples) -> bool {")
    );
    assert!(methods[4].contains("fn adopted(&mut self, generation: Generation) {"));
}

#[test]
fn the_public_traits_are_the_nodes_its_work_and_the_index_bound() {
    let traits: BTreeSet<&str> = SOURCES
        .iter()
        .flat_map(|source| source.lines())
        .filter_map(|line| line.strip_prefix("pub trait "))
        .map(|rest| &rest[..rest.find(['<', ':', ' ']).unwrap()])
        .collect();
    let expected: BTreeSet<&str> = [
        "Node",
        "Processor",
        "PortIndex",
        "BackgroundWork",
        "Readiness",
    ]
    .into();
    assert_eq!(traits, expected);
}

#[test]
fn the_port_iterators_are_returned_as_impl_traits_and_no_type_names_them() {
    for source in SOURCES {
        for needle in ["IntoIterator for", "Iter<'", "Iter {"] {
            assert!(!source.contains(needle), "{needle}");
        }
    }
}
