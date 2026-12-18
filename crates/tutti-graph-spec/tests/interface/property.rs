//! T7: whatever `verify` accepts, a schedule simulator gets the serial result from.
//!
//! The simulator treats a run as a cell of one number. `Process` is a deterministic function of its
//! input values, `Join` wraps-adds, `Align` is a function of its source and its delay. It runs the
//! tasks of each stage in every order (or seeded shuffles for a wide stage) over shared runs whose
//! cells start as garbage, and compares what every op read and what the outputs hold with the
//! serial run, which gives every value a cell of its own.

use crate::fixture::diamond;
use std::collections::BTreeMap;
use tutti_graph_spec::{Input, Op, Plan, RunId, Schedule, TaskId, VerifiedPlan};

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
    /// The cell an idle input reads, or zero if there is none.
    idle: Option<usize>,
}

impl Memory {
    fn input(&self, input: Input<tutti_graph_spec::Audio>) -> u64 {
        match input {
            Input::Idle => self.idle.map_or(0, |cell| self.cells[cell]),
            Input::Value(v) => self.get(v.get()),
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
    plan: &Plan,
    task: TaskId,
    memory: &mut Memory,
    reads: &mut BTreeMap<(u32, usize), Vec<u64>>,
) {
    for (i, op) in plan.program.tasks[task.get() as usize]
        .ops
        .iter()
        .enumerate()
    {
        let key = (task.get(), i);
        match op {
            Op::Process(p) => {
                let inputs: Vec<u64> = p
                    .audio
                    .inputs
                    .iter()
                    .map(|&input| memory.input(input))
                    .collect();
                let seed = inputs
                    .iter()
                    .fold(u64::from(p.node.get()), |acc, &x| mix(acc, x));
                for (k, out) in p.audio.outputs.iter().enumerate() {
                    memory.set(out.get(), mix(seed, k as u64 + 1));
                }
                reads.insert(key, inputs);
            }
            Op::JoinAudio(j) => {
                let inputs: Vec<u64> = j.sources.iter().map(|s| memory.get(s.get())).collect();
                memory.set(
                    j.out.get(),
                    inputs.iter().fold(0, |acc, &x| acc.wrapping_add(x)),
                );
                reads.insert(key, inputs);
            }
            Op::AlignAudio(a) => {
                let x = memory.get(a.source.get());
                memory.set(a.out.get(), mix(u64::from(a.delay.get()) + 1000, x));
                reads.insert(key, vec![x]);
            }
            Op::JoinEvents(_) | Op::AlignEvents(_) => {}
        }
    }
}

fn outputs(plan: &Plan, memory: &Memory) -> Vec<u64> {
    plan.program
        .outputs
        .iter()
        .map(|(_, input)| memory.input(*input))
        .collect()
}

/// Every value in a cell of its own, the tasks in schedule order.
fn serial(plan: &Plan) -> Result {
    let values = plan.program.audio.values.len();
    let mut memory = Memory {
        cells: vec![0; values],
        slot: (0..values).collect(),
        idle: None,
    };
    let mut reads = BTreeMap::new();
    for &task in plan.schedule.tasks() {
        run_task(plan, task, &mut memory, &mut reads);
    }
    Result {
        outputs: outputs(plan, &memory),
        reads,
    }
}

/// Values in the plan's runs, garbage in every cell but the idle one, the tasks of each stage in
/// the order `order` gives.
fn shared(plan: &Plan, order: &[Vec<TaskId>]) -> Result {
    let runs = plan.slots.audio.sizes.len();
    let mut memory = Memory {
        cells: (0..runs as u64)
            .map(|i| if i == 0 { 0 } else { mix(0xDEAD, i) })
            .collect(),
        slot: plan
            .slots
            .audio
            .of_value
            .iter()
            .map(|r| r.get() as usize)
            .collect(),
        idle: Some(0),
    };
    let mut reads = BTreeMap::new();
    for stage in order {
        for &task in stage {
            run_task(plan, task, &mut memory, &mut reads);
        }
    }
    Result {
        outputs: outputs(plan, &memory),
        reads,
    }
}

fn stages_of(plan: &Plan) -> Vec<Vec<TaskId>> {
    (0..plan.schedule.num_stages())
        .map(|s| plan.schedule.stage(s).unwrap().to_vec())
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

/// Whether the shared-run simulation gives the serial result under every order of every stage,
/// trying each stage's orders with the others in schedule order, and all stages shuffled at once.
fn agrees(plan: &Plan, rng: &mut Rng) -> bool {
    let expected = serial(plan);
    let stages = stages_of(plan);
    for (s, stage) in stages.iter().enumerate() {
        for order in orders(stage, rng) {
            let mut run = stages.clone();
            run[s] = order;
            if shared(plan, &run) != expected {
                return false;
            }
        }
    }
    let all: Vec<Vec<TaskId>> = stages
        .iter()
        .map(|stage| orders(stage, rng).pop().unwrap_or_default())
        .collect();
    shared(plan, &all) == expected
}

fn mutate(plan: &mut Plan, rng: &mut Rng) {
    match rng.below(4) {
        0 => {
            let value = rng.below(plan.slots.audio.of_value.len());
            plan.slots.audio.of_value[value] =
                RunId::new(rng.below(plan.slots.audio.sizes.len()) as u32);
        }
        1 => {
            let mut stages = stages_of(plan);
            let from = rng.below(stages.len());
            let at = rng.below(stages[from].len());
            let task = stages[from].remove(at);
            let to = rng.below(stages.len() + 1);
            if to == stages.len() || rng.below(3) == 0 {
                stages.insert(to, vec![task]);
            } else {
                let place = rng.below(stages[to].len() + 1);
                stages[to].insert(place, task);
            }
            plan.schedule = Schedule::new(stages).unwrap();
        }
        2 => {
            let t = rng.below(plan.program.tasks.len());
            let mut ops = plan.program.tasks[t].ops.to_vec();
            let (a, b) = (rng.below(ops.len()), rng.below(ops.len()));
            ops.swap(a, b);
            plan.program.tasks[t].ops = ops.into();
        }
        _ => {
            let mut stages = stages_of(plan);
            let s = rng.below(stages.len());
            let len = stages[s].len();
            let (a, b) = (rng.below(len), rng.below(len));
            stages[s].swap(a, b);
            plan.schedule = Schedule::new(stages).unwrap();
        }
    }
}

#[test]
fn what_verify_accepts_simulates_like_the_serial_run() {
    let (spec, base) = diamond();
    let mut rng = Rng(0x7_7357);
    let (mut accepted, mut refused) = (0, 0);
    for _ in 0..4000 {
        let mut plan = base.clone();
        for _ in 0..=rng.below(3) {
            mutate(&mut plan, &mut rng);
        }
        let verdict = VerifiedPlan::verify(&spec, plan.clone());
        match verdict {
            Ok(_) => {
                accepted += 1;
                assert!(
                    agrees(&plan, &mut rng),
                    "verify accepted a plan the simulator disagrees with: {plan:#?}"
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
    let (spec, mut plan) = diamond();
    plan.slots.audio.of_value[2] = plan.slots.audio.of_value[1];
    assert!(VerifiedPlan::verify(&spec, plan.clone()).is_err());
    assert!(!agrees(&plan, &mut Rng(1)));
}
