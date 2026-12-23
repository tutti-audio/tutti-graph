//! R33, T5: a block's result is the same bit for bit at 1 and at N threads.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::rig::{Rig, WORKER_COUNTS, do_busy_work, schedule_with_widths};

const WIDTH: u32 = 8;
const STAGES: u32 = 6;

/// A wide fixed graph: task `(stage, column)` folds the previous stage's cells, in column order,
/// with a float expression whose result depends on the order of its operands.
fn schedule() -> tutti_graph_pool::Schedule {
    schedule_with_widths(&[WIDTH; STAGES as usize])
}

fn render(rig: &mut Rig, input: f64) -> Vec<u64> {
    let cells: Vec<AtomicU64> = (0..STAGES * WIDTH).map(|_| AtomicU64::new(0)).collect();
    rig.pool().for_each(&schedule(), |task| {
        let stage = task.get() / WIDTH;
        let column = task.get() % WIDTH;
        do_busy_work(task.get());
        let value = if stage == 0 {
            input * f64::from(column + 1) + 1.0 / f64::from(column + 3)
        } else {
            let mut accumulator = 0.1 * f64::from(column + 1);
            for from in 0..WIDTH {
                let previous = f64::from_bits(
                    cells[((stage - 1) * WIDTH + from) as usize].load(Ordering::Relaxed),
                );
                accumulator = accumulator * 0.999_999_7 + previous * (1.0 + 1e-7 * f64::from(from));
            }
            accumulator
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
