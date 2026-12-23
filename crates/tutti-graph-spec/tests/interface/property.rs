//! T7: whatever `verify` accepts, a schedule simulator gets the serial result from.
//!
//! The simulator holds the arena as a row of numbers and a delay line as one number. A value writes every
//! number of its range and reads them all back, so a clobber of any part shows. `NodeCall` is a
//! deterministic function of its input values and feeds the line of each output port that has one,
//! `Sum` wraps-adds, a delay is a function of its line's cell and its length. It runs the tasks in every order
//! the task graph allows (every linear extension, for a graph this small) over an arena that starts as
//! garbage, and compares what every operation read and what the outputs hold with a serial execution, which
//! gives every value a place of its own.

use crate::fixture::{diamond, edit_stages, set_stages, stages_of};
use std::collections::BTreeMap;
use tutti_graph_node::{AudioSource, PortIndex};
use tutti_graph_spec::{
    AudioLineSource, AudioSignal, DelayLines, Draft, Input, Operation, Plan, TaskId, ValueId,
};

/// A splitmix64 generator: the same sequence for the same seed on every platform.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn mix(a: u64, b: u64) -> u64 {
    (a ^ b.rotate_left(17))
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .rotate_left(29)
        ^ b
}

/// The place of an operation: task, position.
type Place = (usize, usize);

/// What executing the program leaves: what each operation read, and what the outputs hold.
#[derive(Debug, PartialEq, Eq)]
struct Trace {
    reads: BTreeMap<Place, Vec<u64>>,
    outputs: Vec<u64>,
}

/// The cells and where each value lies in them.
struct Memory {
    cells: Vec<u64>,
    /// The first cell and the number of cells of each value.
    range: Vec<(usize, usize)>,
    /// The cell each delay line holds, by its source.
    lines: BTreeMap<AudioLineSource, u64>,
}

impl Memory {
    fn input(&self, input: Input<tutti_graph_spec::AudioSignal>) -> u64 {
        match input {
            Input::Silence(_) => 0,
            Input::Value(v) => self.get(v),
        }
    }

    /// What a value holds: all its cells folded, so that a change to any of them shows.
    fn get(&self, value: ValueId<tutti_graph_spec::AudioSignal>) -> u64 {
        let (start, len) = self.range[value.get() as usize];
        self.cells[start..start + len]
            .iter()
            .fold(0x51, |acc, &x| mix(acc, x))
    }

    fn set(&mut self, value: ValueId<tutti_graph_spec::AudioSignal>, x: u64) {
        let (start, len) = self.range[value.get() as usize];
        for (i, cell) in self.cells[start..start + len].iter_mut().enumerate() {
            *cell = mix(x, i as u64);
        }
    }
}

fn run_task(
    draft: &Draft,
    lines: &DelayLines<AudioSignal>,
    task: usize,
    memory: &mut Memory,
    reads: &mut BTreeMap<Place, Vec<u64>>,
) {
    let operations = &draft
        .tasks
        .task(TaskId::new(task as u32))
        .unwrap()
        .operations;
    for (i, op) in operations.iter().enumerate() {
        let place = (task, i);
        match op {
            Operation::Call(p) => {
                let inputs: Vec<u64> = p
                    .audio
                    .inputs
                    .iter()
                    .map(|&input| memory.input(input))
                    .collect();
                let seed = inputs.iter().fold(p.node.get(), |acc, &x| mix(acc, x));
                for (k, (out, index)) in p.audio.outputs.iter().zip(0u8..).enumerate() {
                    let x = mix(seed, k as u64 + 1);
                    memory.set(*out, x);
                    // The output port feeds its line, if the program has one.
                    for line in lines.iter() {
                        if let AudioLineSource::Source(port) = line.source
                            && port.node == p.node
                            && matches!(port.index, AudioSource::Output(output) if output.position() == usize::from(index))
                        {
                            memory.lines.insert(line.source, memory.get(*out));
                        }
                    }
                }
                reads.insert(place, inputs);
            }
            Operation::SumAudio(s) => {
                let inputs: Vec<u64> = s.inputs.iter().map(|&v| memory.get(v)).collect();
                memory.set(
                    s.output,
                    inputs.iter().fold(0, |acc, &x| acc.wrapping_add(x)),
                );
                reads.insert(place, inputs);
            }
            Operation::DelayAudio(d) => {
                let x = memory.lines[&d.line];
                memory.set(d.output, mix(d.length.get() as u64 + 1000, x));
                reads.insert(place, vec![x]);
            }
            Operation::CopyAudio(c) => {
                let x = memory.input(c.input);
                memory.set(c.output, x);
                reads.insert(place, vec![x]);
            }
            Operation::SumEvents(_) | Operation::DelayEvents(_) | Operation::CopyEvents(_) => {}
        }
    }
}

fn outputs(draft: &Draft, memory: &Memory) -> Vec<u64> {
    draft
        .program
        .outputs
        .iter()
        .map(|output| memory.input(output.value))
        .collect()
}

/// A task order: every task once.
type Order = Vec<usize>;

/// Every order of the tasks that the task graph allows, or the first `limit` of them.
fn linear_extensions(draft: &Draft, limit: usize) -> Vec<Order> {
    fn extend(
        draft: &Draft,
        waiting: &mut Vec<u32>,
        order: &mut Order,
        all: &mut Vec<Order>,
        limit: usize,
    ) {
        if all.len() >= limit {
            return;
        }
        if order.len() == waiting.len() {
            all.push(order.clone());
            return;
        }
        for task in 0..waiting.len() {
            if waiting[task] != 0 || order.contains(&task) {
                continue;
            }
            for &next in draft.tasks.successors(TaskId::new(task as u32)) {
                waiting[next.index()] -= 1;
            }
            order.push(task);
            extend(draft, waiting, order, all, limit);
            order.pop();
            for &next in draft.tasks.successors(TaskId::new(task as u32)) {
                waiting[next.index()] += 1;
            }
        }
    }
    let mut all = Vec::new();
    extend(
        draft,
        &mut draft.tasks.in_degrees().to_vec(),
        &mut Vec::new(),
        &mut all,
        limit,
    );
    all
}

/// Every value in a cell range of its own, every line starting at zero, the tasks in the first order.
fn serial_trace(draft: &Draft, lines: &DelayLines<AudioSignal>, order: &Order) -> Trace {
    let mut start = 0;
    let range: Vec<(usize, usize)> = draft
        .program
        .audio
        .iter()
        .map(|size| {
            let len = size.count();
            start += len;
            (start - len, len)
        })
        .collect();
    let mut memory = Memory {
        cells: vec![0; start],
        range,
        lines: lines.iter().map(|line| (line.source, 0)).collect(),
    };
    let mut reads = BTreeMap::new();
    for &task in order {
        run_task(draft, lines, task, &mut memory, &mut reads);
    }
    Trace {
        outputs: outputs(draft, &memory),
        reads,
    }
}

/// Values in the draft's arena, garbage in every cell and every line, the tasks in `order`.
fn shared_arena_trace(draft: &Draft, lines: &DelayLines<AudioSignal>, order: &Order) -> Trace {
    let mut memory = Memory {
        cells: (0..draft.storage.audio.len as u64)
            .map(|i| mix(0xDEAD, i))
            .collect(),
        range: draft
            .storage
            .audio
            .offsets
            .iter()
            .zip(draft.program.audio.iter())
            .map(|(&offset, size)| (offset as usize, size.count()))
            .collect(),
        // A line is the instance's own storage, never shared with the arena: garbage until fed.
        lines: lines
            .iter()
            .map(|line| {
                (
                    line.source,
                    mix(0xBEEF, u64::from(line.length.get() as u32)),
                )
            })
            .collect(),
    };
    let mut reads = BTreeMap::new();
    for &task in order {
        run_task(draft, lines, task, &mut memory, &mut reads);
    }
    Trace {
        outputs: outputs(draft, &memory),
        reads,
    }
}

/// The audio delay lines of the graph, which the plan derives: the same for every mutant of `draft`.
fn audio_lines_of(topology: &tutti_graph_spec::Topology, draft: &Draft) -> DelayLines<AudioSignal> {
    Plan::verify(topology, &tutti_graph_spec::Lifetimes::new(), draft.clone())
        .unwrap()
        .audio_lines()
        .clone()
}

/// Whether the shared-arena simulation gives the serial result under every order the task graph allows.
fn agrees_with_serial(draft: &Draft, lines: &DelayLines<AudioSignal>) -> bool {
    let orders = linear_extensions(draft, 500);
    let expected = serial_trace(draft, lines, &orders[0]);
    orders
        .iter()
        .all(|order| shared_arena_trace(draft, lines, order) == expected)
}

fn mutate(draft: &mut Draft, rng: &mut Rng) {
    match rng.below(4) {
        0 => {
            let value = rng.below(draft.storage.audio.offsets.len());
            draft.storage.audio.offsets[value] = u32::try_from(rng.below(13) * 64).unwrap();
        }
        1 => {
            // Move a task to another place in the order of execution, across a stage boundary or not.
            let mut tasks: Vec<_> = stages_of(draft).into_iter().flatten().collect();
            let from = rng.below(tasks.len());
            let task = tasks.remove(from);
            tasks.insert(rng.below(tasks.len() + 1), task);
            set_stages(draft, tasks.into_iter().map(|task| vec![task]).collect());
            // Each task alone in its stage: a serial program, then re-cut below by another mutation.
            let mut left = draft.tasks.len();
            let mut flat: Vec<_> = stages_of(draft).into_iter().flatten().collect();
            let mut cut = Vec::new();
            while left > 0 {
                let len = 1 + rng.below(left);
                cut.push(flat.drain(..len).collect::<Vec<_>>());
                left -= len;
            }
            set_stages(draft, cut);
        }
        2 => edit_stages(draft, |stages| {
            let s = rng.below(stages.len());
            let t = rng.below(stages[s].len());
            let ops = &mut stages[s][t].1;
            let (a, b) = (rng.below(ops.len()), rng.below(ops.len()));
            ops.swap(a, b);
        }),
        _ => {
            // Cut the tasks into other stages: random stage lengths with the same total.
            let mut flat: Vec<_> = stages_of(draft).into_iter().flatten().collect();
            let mut left = flat.len();
            let mut cut = Vec::new();
            while left > 0 {
                let len = 1 + rng.below(left);
                cut.push(flat.drain(..len).collect::<Vec<_>>());
                left -= len;
            }
            set_stages(draft, cut);
        }
    }
}

#[test]
fn what_verify_accepts_simulates_like_the_serial_order() {
    let (topology, base) = diamond();
    let lines = audio_lines_of(&topology, &base);
    let mut rng = Rng(0x7_7357);
    let (mut accepted, mut refused) = (0, 0);
    for _ in 0..4000 {
        let mut draft = base.clone();
        for _ in 0..=rng.below(3) {
            mutate(&mut draft, &mut rng);
        }
        match Plan::verify(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            draft.clone(),
        ) {
            Ok(_) => {
                accepted += 1;
                assert!(
                    agrees_with_serial(&draft, &lines),
                    "verify accepted a draft the simulator disagrees with: {draft:#?}"
                );
            }
            Err(_) => refused += 1,
        }
    }
    // The property is not vacuous: many mutants are accepted and many refused.
    assert!(accepted > 100, "{accepted} accepted");
    assert!(refused > 100, "{refused} refused");
}

#[test]
fn the_simulator_sees_a_clobber() {
    // a1 and a2 are written by two tasks no edge orders; in one execution, whichever writes second wins.
    let (topology, mut draft) = diamond();
    let lines = audio_lines_of(&topology, &draft);
    draft.storage.audio.offsets[2] = draft.storage.audio.offsets[1];
    assert!(
        Plan::verify(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            draft.clone()
        )
        .is_err()
    );
    assert!(!agrees_with_serial(&draft, &lines));
}

#[test]
fn the_simulator_sees_a_delay_that_runs_before_its_line_is_fed() {
    // The delay on the line of A moves into the task of S, before A's `NodeCall` feeds the line.
    let (topology, mut draft) = diamond();
    let lines = audio_lines_of(&topology, &draft);
    edit_stages(&mut draft, |stages| {
        let delay = stages[2][0].1.remove(0);
        stages[0][0].1.push(delay);
    });
    assert!(
        Plan::verify(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            draft.clone()
        )
        .is_err()
    );
    assert!(!agrees_with_serial(&draft, &lines));
}
