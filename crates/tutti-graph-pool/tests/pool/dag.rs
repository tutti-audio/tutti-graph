//! The executor on dependency graphs: every task runs once per block, after every predecessor and
//! seeing its writes, on any shape and any number of workers, and the schedule takes block after
//! block.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use tutti_graph_pool::{Schedule, ScheduleError, ScheduledTask, TaskIndex};

use crate::rig::{Rig, WORKER_COUNTS, do_busy_work};

/// splitmix64: a fixed seed gives the same graphs on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u32) -> u32 {
        u32::try_from(self.next() % u64::from(bound)).unwrap()
    }
}

/// A graph as the tests state it: the successors of each task and its priority.
struct Graph {
    successors: Vec<Vec<u32>>,
    priorities: Vec<u32>,
}

impl Graph {
    fn new(successors: Vec<Vec<u32>>) -> Self {
        let priorities = vec![0; successors.len()];
        Self {
            successors,
            priorities,
        }
    }

    fn schedule(&self) -> Schedule {
        Schedule::from_successors(self.successors.iter().zip(&self.priorities).map(
            |(successors, &priority)| ScheduledTask {
                priority,
                successors: successors.iter().map(|&t| TaskIndex::new(t)),
            },
        ))
        .unwrap()
    }

    fn predecessors(&self) -> Vec<Vec<u32>> {
        let mut predecessors = vec![Vec::new(); self.successors.len()];
        for (task, successors) in self.successors.iter().enumerate() {
            for &target in successors {
                predecessors[target as usize].push(task as u32);
            }
        }
        predecessors
    }

    /// A random DAG of `tasks` tasks: an edge from an earlier to a later task of a hidden order
    /// with probability `percent`/100, the task numbers shuffled so the order is not the number.
    fn random(rng: &mut Rng, tasks: u32, percent: u32) -> Self {
        let mut label: Vec<u32> = (0..tasks).collect();
        for i in (1..tasks as usize).rev() {
            label.swap(i, rng.below(i as u32 + 1) as usize);
        }
        let mut successors = vec![Vec::new(); tasks as usize];
        for from in 0..tasks {
            for to in from + 1..tasks {
                if rng.below(100) < percent {
                    successors[label[from as usize] as usize].push(label[to as usize]);
                }
            }
        }
        let mut graph = Self::new(successors);
        graph.priorities = (0..tasks).map(|_| rng.below(4)).collect();
        graph
    }
}

/// Runs `blocks` blocks of `graph` on a pool of `workers`. Each task checks that every
/// predecessor wrote this block's stamp (a relaxed cell: only the pool's ordering shows it) and
/// writes its own; after each block every task has run once.
fn assert_blocks_run_in_order(graph: &Graph, workers: usize, blocks: u32, what: &str) {
    let schedule = graph.schedule();
    let predecessors = graph.predecessors();
    let tasks = graph.successors.len();
    let stamps: Vec<AtomicU64> = (0..tasks).map(|_| AtomicU64::new(0)).collect();
    let times_run: Vec<AtomicU32> = (0..tasks).map(|_| AtomicU32::new(0)).collect();
    let mut rig = Rig::new(workers);
    for block in 1..=u64::from(blocks) {
        rig.pool().for_each(&schedule, |task| {
            let me = task.get() as usize;
            for &predecessor in &predecessors[me] {
                assert_eq!(
                    stamps[predecessor as usize].load(Ordering::Relaxed),
                    block,
                    "{what}: task {me} started before its predecessor {predecessor} finished, \
                     block {block}, {workers} workers"
                );
            }
            do_busy_work(task.get() ^ block as u32);
            times_run[me].fetch_add(1, Ordering::Relaxed);
            stamps[me].store(block, Ordering::Relaxed);
        });
        for (task, count) in times_run.iter().enumerate() {
            assert_eq!(
                count.swap(0, Ordering::Relaxed),
                1,
                "{what}: task {task}, block {block}, {workers} workers"
            );
        }
    }
}

#[test]
fn random_dags_run_every_task_once_after_its_predecessors_at_any_worker_count() {
    let mut rng = Rng(0x7475_7474_6921);
    for case in 0..24 {
        let tasks = 1 + rng.below(40);
        let percent = [0, 5, 15, 40][case % 4];
        let graph = Graph::random(&mut rng, tasks, percent);
        for workers in WORKER_COUNTS {
            assert_blocks_run_in_order(&graph, workers, 30, &format!("random case {case}"));
        }
    }
}

#[test]
fn a_chain_a_diamond_a_wide_fan_out_and_a_wide_fan_in_run_in_order() {
    let chain = Graph::new(
        (0..12u32)
            .map(|t| if t < 11 { vec![t + 1] } else { vec![] })
            .collect(),
    );
    let diamond = Graph::new(vec![vec![1, 2], vec![3], vec![3], vec![]]);
    let fan_out = Graph::new(
        std::iter::once((1..=40).collect())
            .chain(std::iter::repeat_n(vec![], 40))
            .collect(),
    );
    let fan_in = Graph::new(
        std::iter::repeat_n(vec![40], 40)
            .chain(std::iter::once(vec![]))
            .collect(),
    );
    for (name, graph) in [
        ("chain", &chain),
        ("diamond", &diamond),
        ("fan-out", &fan_out),
        ("fan-in", &fan_in),
    ] {
        for workers in WORKER_COUNTS {
            assert_blocks_run_in_order(graph, workers, 60, name);
        }
    }
}

#[test]
fn many_consecutive_blocks_on_one_schedule_each_run_every_task_once() {
    // A diamond of diamonds: the counters of the shared tasks reset 2000 times.
    let graph = Graph::new(vec![
        vec![1, 2],
        vec![3, 4],
        vec![3, 4],
        vec![5],
        vec![5],
        vec![],
    ]);
    for workers in WORKER_COUNTS {
        assert_blocks_run_in_order(&graph, workers, 2000, "repeated blocks");
    }
}

#[test]
fn a_schedule_takes_another_block_after_a_block_that_panicked() {
    let graph = Graph::new(vec![vec![1, 2, 3], vec![4], vec![4], vec![4], vec![]]);
    let schedule = graph.schedule();
    for workers in WORKER_COUNTS {
        let mut rig = Rig::new(workers);
        for failing in 0..5u32 {
            let result = catch_unwind(AssertUnwindSafe(|| {
                rig.pool().for_each(&schedule, |task| {
                    assert!(task.get() != failing, "failed");
                });
            }));
            assert!(result.is_err());
            let times_run: Vec<AtomicU32> = (0..5).map(|_| AtomicU32::new(0)).collect();
            rig.pool().for_each(&schedule, |task| {
                times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
            });
            assert!(
                times_run
                    .iter()
                    .all(|count| count.load(Ordering::Relaxed) == 1)
            );
        }
    }
}

#[test]
fn a_thread_continues_with_the_ready_successor_of_highest_priority_and_queues_the_rest() {
    // Task 0 makes 1..=4 ready. With no worker the caller continues with 3 (priority 9), then
    // takes the others from the queue in the order they were queued: 2 (queued when it was found
    // not above 1), 1 (queued when 3 displaced it), 4.
    let mut graph = Graph::new(vec![vec![1, 2, 3, 4], vec![], vec![], vec![], vec![]]);
    graph.priorities = vec![0, 5, 5, 9, 5];
    let schedule = graph.schedule();
    let mut rig = Rig::new(0);
    let order = Mutex::new(Vec::new());
    rig.pool()
        .for_each(&schedule, |task| order.lock().unwrap().push(task.get()));
    assert_eq!(order.into_inner().unwrap(), [0, 3, 2, 1, 4]);
}

#[test]
fn roots_are_taken_in_order_and_a_chain_runs_in_its_order() {
    let graph = Graph::new(vec![vec![], vec![], vec![]]);
    let mut rig = Rig::new(0);
    let order = Mutex::new(Vec::new());
    rig.pool().for_each(&graph.schedule(), |task| {
        order.lock().unwrap().push(task.get())
    });
    assert_eq!(order.into_inner().unwrap(), [0, 1, 2]);
}

#[test]
fn an_empty_dag_runs_nothing() {
    let schedule = Schedule::from_offsets(&[0], &[], &[]).unwrap();
    for workers in WORKER_COUNTS {
        let mut rig = Rig::new(workers);
        rig.pool().for_each(&schedule, |_| panic!("no task to run"));
    }
}

#[test]
fn a_block_that_uses_a_schedule_another_block_is_using_panics_by_name() {
    let schedule = Graph::new(vec![vec![]]).schedule();
    let mut outer = Rig::new(0);
    let result = catch_unwind(AssertUnwindSafe(|| {
        outer.pool().for_each(&schedule, |_| {
            Rig::new(0).pool().for_each(&schedule, |_| {});
        });
    }));
    let payload = result.expect_err("the inner block is refused");
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or_default();
    assert!(text.contains("one for_each at a time"), "{text}");
    // The outer block still ended cleanly: the schedule takes another.
    outer.pool().for_each(&schedule, |_| {});
}

#[test]
fn a_schedule_that_is_not_a_valid_dag_is_refused_by_name() {
    assert_eq!(
        Schedule::from_offsets(&[0, 1, 2], &[1, 0], &[0, 0]),
        Err(ScheduleError::Cycle)
    );
}
