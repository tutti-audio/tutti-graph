//! T7: whatever `verify` accepts, a schedule simulator gets the serial result from.
//!
//! The simulator treats a buffer as a cell of one number. `Process` is a deterministic function of its
//! input values, `Sum` wraps-adds, `Delay` is a function of its input and its length. It runs the
//! tasks of each stage in every order (or seeded shuffles for a wide stage) over shared buffers whose
//! cells start as garbage, and compares what every op read and what the outputs hold with the
//! serial run, which gives every value a cell of its own.

use crate::fixture::diamond;
use std::collections::BTreeMap;
use tutti_graph_spec::{AudioSignal, BufferId, Draft, Operation, Plan, Stages, TaskId, ValueId};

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

/// What a run of the program leaves: what each op read, and what the outputs hold.
#[derive(Debug, PartialEq, Eq)]
struct Result {
    reads: BTreeMap<(u32, usize), Vec<u64>>,
    outputs: Vec<u64>,
}

/// The cells and the map from a value to its cell.
struct Memory {
    cells: Vec<u64>,
    slot: Vec<usize>,
    /// The cell an unwired input reads, or zero if there is none.
    idle: Option<usize>,
}

impl Memory {
    fn input(&self, input: Option<ValueId<AudioSignal>>) -> u64 {
        match input {
            None => self.idle.map_or(0, |cell| self.cells[cell]),
            Some(v) => self.get(v.get()),
        }
    }

    fn get(&self, value: u32) -> u64 {
        self.cells[self.slot[value as usize]]
    }

    fn set(&mut self, value: u32, x: u64) {
        let cell = self.slot[value as usize];
        self.cells[cell] = x;
    }
}

fn run_task(
    draft: &Draft,
    task: TaskId,
    memory: &mut Memory,
    reads: &mut BTreeMap<(u32, usize), Vec<u64>>,
) {
    for (i, op) in draft.program.tasks[task.get() as usize]
        .operations
        .iter()
        .enumerate()
    {
        let key = (task.get(), i);
        match op {
            Operation::Process(p) => {
                let inputs: Vec<u64> = p
                    .audio
                    .inputs
                    .iter()
                    .map(|&input| memory.input(input))
                    .collect();
                let seed = inputs.iter().fold(p.node.get(), |acc, &x| mix(acc, x));
                for (k, out) in p.audio.outputs.iter().enumerate() {
                    memory.set(out.get(), mix(seed, k as u64 + 1));
                }
                reads.insert(key, inputs);
            }
            Operation::SumAudio(s) => {
                let inputs: Vec<u64> = s.inputs.iter().map(|v| memory.get(v.get())).collect();
                memory.set(
                    s.output.get(),
                    inputs.iter().fold(0, |acc, &x| acc.wrapping_add(x)),
                );
                reads.insert(key, inputs);
            }
            Operation::DelayAudio(d) => {
                let x = memory.get(d.input.get());
                memory.set(d.output.get(), mix(d.length.get() as u64 + 1000, x));
                reads.insert(key, vec![x]);
            }
            Operation::SumEvents(_) | Operation::DelayEvents(_) => {}
        }
    }
}

fn outputs(draft: &Draft, memory: &Memory) -> Vec<u64> {
    draft
        .program
        .output_values
        .iter()
        .map(|(_, input)| memory.input(*input))
        .collect()
}

/// Every value in a cell of its own, the tasks in schedule order.
fn serial(draft: &Draft) -> Result {
    let values = draft.program.audio_widths.len();
    let mut memory = Memory {
        cells: vec![0; values],
        slot: (0..values).collect(),
        idle: None,
    };
    let mut reads = BTreeMap::new();
    for position in 0..draft.stages.num_tasks() {
        run_task(draft, task_at(position), &mut memory, &mut reads);
    }
    Result {
        outputs: outputs(draft, &memory),
        reads,
    }
}

/// Values in the draft's buffers, garbage in every cell but the silence one, the tasks of each stage in
/// the order `order` gives.
fn shared(draft: &Draft, order: &[Vec<TaskId>]) -> Result {
    // Cell 0 is the silence buffer; the numbered buffers follow it.
    let cells = draft.audio.buffer_sizes.len() + 1;
    let mut memory = Memory {
        cells: (0..cells as u64)
            .map(|i| if i == 0 { 0 } else { mix(0xDEAD, i) })
            .collect(),
        slot: (0..draft.audio.buffer_of_value.len() as u32)
            .map(|v| {
                draft
                    .audio
                    .instance_slot(Some(ValueId::<AudioSignal>::new(v)))
                    .unwrap()
            })
            .collect(),
        idle: Some(0),
    };
    let mut reads = BTreeMap::new();
    for stage in order {
        for &task in stage {
            run_task(draft, task, &mut memory, &mut reads);
        }
    }
    Result {
        outputs: outputs(draft, &memory),
        reads,
    }
}

fn task_at(position: usize) -> TaskId {
    TaskId::new(u32::try_from(position).unwrap())
}

fn stages_of(draft: &Draft) -> Vec<Vec<TaskId>> {
    (0..draft.stages.num_stages())
        .map(|s| {
            draft
                .stages
                .tasks_in_stage(s)
                .unwrap()
                .map(task_at)
                .collect()
        })
        .collect()
}

fn permutations(items: &[TaskId]) -> Vec<Vec<TaskId>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut all = Vec::new();
    for i in 0..items.len() {
        let mut rest = items.to_vec();
        let head = rest.remove(i);
        for mut tail in permutations(&rest) {
            tail.insert(0, head);
            all.push(tail);
        }
    }
    all
}

/// The orders to try for one stage: all of them up to five tasks, else seeded shuffles.
fn orders(stage: &[TaskId], rng: &mut Rng) -> Vec<Vec<TaskId>> {
    if stage.len() <= 5 {
        return permutations(stage);
    }
    (0..24)
        .map(|_| {
            let mut shuffled = stage.to_vec();
            for i in (1..shuffled.len()).rev() {
                shuffled.swap(i, rng.below(i + 1));
            }
            shuffled
        })
        .collect()
}

/// Whether the shared-buffer simulation gives the serial result under every order of every stage,
/// trying each stage's orders with the others in schedule order, and all stages shuffled at once.
fn agrees(draft: &Draft, rng: &mut Rng) -> bool {
    let expected = serial(draft);
    let stages = stages_of(draft);
    for (s, stage) in stages.iter().enumerate() {
        for order in orders(stage, rng) {
            let mut run = stages.clone();
            run[s] = order;
            if shared(draft, &run) != expected {
                return false;
            }
        }
    }
    let all: Vec<Vec<TaskId>> = stages
        .iter()
        .map(|stage| orders(stage, rng).pop().unwrap_or_default())
        .collect();
    shared(draft, &all) == expected
}

fn mutate(draft: &mut Draft, rng: &mut Rng) {
    match rng.below(4) {
        0 => {
            let value = rng.below(draft.audio.buffer_of_value.len());
            draft.audio.buffer_of_value[value] =
                BufferId::new(rng.below(draft.audio.buffer_sizes.len()) as u32);
        }
        1 => {
            // Move a task to another place in the run order, across a stage boundary or not.
            let mut tasks = draft.program.tasks.to_vec();
            let from = rng.below(tasks.len());
            let task = tasks.remove(from);
            tasks.insert(rng.below(tasks.len() + 1), task);
            draft.program.tasks = tasks.into();
        }
        2 => {
            let t = rng.below(draft.program.tasks.len());
            let mut ops = draft.program.tasks[t].operations.to_vec();
            let (a, b) = (rng.below(ops.len()), rng.below(ops.len()));
            ops.swap(a, b);
            draft.program.tasks[t].operations = ops.into();
        }
        _ => {
            // Cut the tasks into other stages: random stage lengths with the same total.
            let mut left = draft.program.tasks.len();
            let mut lens = Vec::new();
            while left > 0 {
                let len = 1 + rng.below(left);
                lens.push(len);
                left -= len;
            }
            draft.stages = Stages::new(lens).unwrap();
        }
    }
}

#[test]
fn what_verify_accepts_simulates_like_the_serial_run() {
    let (graph, base) = diamond();
    let mut rng = Rng(0x7_7357);
    let (mut accepted, mut refused) = (0, 0);
    for _ in 0..4000 {
        let mut draft = base.clone();
        for _ in 0..=rng.below(3) {
            mutate(&mut draft, &mut rng);
        }
        let verdict = Plan::verify(&graph, draft.clone());
        match verdict {
            Ok(_) => {
                accepted += 1;
                assert!(
                    agrees(&draft, &mut rng),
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
    // v1 and v2 are written by two tasks of one stage; in one run, whichever writes second wins.
    let (graph, mut draft) = diamond();
    draft.audio.buffer_of_value[2] = draft.audio.buffer_of_value[1];
    assert!(Plan::verify(&graph, draft.clone()).is_err());
    assert!(!agrees(&draft, &mut Rng(1)));
}
