//! R42, R45, R46, R84, R85: the API surface, read from the source of the crate.

use std::collections::BTreeSet;

const IO: &str = include_str!("../../src/io.rs");
const NODE: &str = include_str!("../../src/node.rs");
const SOURCES: [&str; 5] = [
    include_str!("../../src/declaration.rs"),
    IO,
    NODE,
    include_str!("../../src/port.rs"),
    include_str!("../../src/lib.rs"),
];

/// The public function names in the body of the first `impl` whose header contains `header`.
fn public_fns<'s>(source: &'s str, header: &str) -> BTreeSet<&'s str> {
    let start = source.find(header).unwrap_or_else(|| panic!("no {header}"));
    let body = &source[start..];
    let end = body.find("\n}\n").unwrap();
    body[..end]
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let rest = line
                .strip_prefix("pub const fn ")
                .or_else(|| line.strip_prefix("pub fn "))?;
            Some(&rest[..rest.find(['(', '<']).unwrap()])
        })
        .collect()
}

#[test]
fn io_gives_one_time_fact_and_the_ports_and_nothing_else() {
    let io = public_fns(IO, "impl<'a, 'b, F: Float> Io<'a, 'b, F> {");
    let expected: BTreeSet<&str> = [
        "new",
        "frames",
        "frame",
        "audio",
        "block",
        "event_input",
        "event_output",
    ]
    .into();
    assert_eq!(io, expected);
}

#[test]
fn io_has_no_loss_counter_and_no_log() {
    for needle in ["count_lost", "fn log", "tracing", "println!"] {
        assert!(!IO.contains(needle), "{needle}");
    }
}

#[test]
fn the_processor_trait_has_the_one_method_process() {
    let start = NODE.find("pub trait Processor<F: Float>: Send {").unwrap();
    let body = &NODE[start..];
    let body = &body[..body.find("\n}\n").unwrap()];
    let methods: Vec<&str> = body
        .lines()
        .filter(|l| l.trim_start().starts_with("fn "))
        .collect();
    assert_eq!(methods.len(), 1, "{methods:?}");
    assert!(methods[0].contains("fn process(&mut self, io: &mut Io<'_, '_, F>);"));
}

#[test]
fn the_public_traits_are_node_processor_and_the_index_bound() {
    let traits: BTreeSet<&str> = SOURCES
        .iter()
        .flat_map(|source| source.lines())
        .filter_map(|line| line.strip_prefix("pub trait "))
        .map(|rest| &rest[..rest.find(['<', ':', ' ']).unwrap()])
        .collect();
    let expected: BTreeSet<&str> = ["Node", "Processor", "PortIndex"].into();
    assert_eq!(traits, expected);
}
