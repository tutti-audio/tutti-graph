//! R33, T5: a block's result is the same bit for bit at 1 and at N threads.

use std::sync::atomic::{AtomicU64, Ordering};

use tutti_graph_pool::{Schedule, TaskId};

use crate::rig::{Rig, WORKER_COUNTS, busy};

const WIDTH: u32 = 8;
const STAGES: u32 = 6;

/// A wide fixed graph: task `(stage, lane)` folds the previous stage's cells, in lane order, with
/// a float expression whose result depends on the order of its operands.
fn schedule() -> Schedule {
    Schedule::new(
        (0..STAGES).map(|stage| (0..WIDTH).map(move |lane| TaskId::new(stage * WIDTH + lane))),
    )
    .unwrap()
}

fn render(rig: &mut Rig, input: f64) -> Vec<u64> {
    let cells: Vec<AtomicU64> = (0..STAGES * WIDTH).map(|_| AtomicU64::new(0)).collect();
    rig.pool().for_each(&schedule(), |task| {
        let (stage, lane) = (task.get() / WIDTH, task.get() % WIDTH);
        busy(task.get());
        let value = if stage == 0 {
            input * f64::from(lane + 1) + 1.0 / f64::from(lane + 3)
        } else {
            let mut acc = 0.1 * f64::from(lane + 1);
            for from in 0..WIDTH {
                let previous = f64::from_bits(
                    cells[((stage - 1) * WIDTH + from) as usize].load(Ordering::Relaxed),
                );
                acc = acc * 0.999_999_7 + previous * (1.0 + 1e-7 * f64::from(from));
            }
            acc
        };
        cells[task.get() as usize].store(value.to_bits(), Ordering::Relaxed);
    });
    cells
        .iter()
        .map(|cell| cell.load(Ordering::Relaxed))
        .collect()
}

#[test]
fn a_render_is_bit_identical_at_any_number_of_workers() {
    let mut reference = Rig::new(0);
    let expected: Vec<Vec<u64>> = (0..40)
        .map(|block| render(&mut reference, 0.37 * f64::from(block) + 0.011))
        .collect();
    assert_ne!(expected[0], expected[1], "the blocks differ");
    for workers in WORKER_COUNTS {
        let mut rig = Rig::new(workers);
        for _ in 0..5 {
            for (block, want) in expected.iter().enumerate() {
                let got = render(&mut rig, 0.37 * block as f64 + 0.011);
                assert_eq!(&got, want, "block {block} at {workers} workers");
            }
        }
    }
}
