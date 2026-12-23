//! X1: a task starts only after every task of an earlier stage has ended, and sees its writes.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::rig::{Rig, WORKER_COUNTS, do_busy_work, schedule_with_widths};

#[test]
fn no_task_starts_before_every_task_of_an_earlier_stage_has_ended() {
    let widths = [5u32, 1, 9, 2, 7, 3];
    let schedule = schedule_with_widths(&widths);
    let stage_of: Vec<usize> = widths
        .iter()
        .enumerate()
        .flat_map(|(stage, &width)| std::iter::repeat_n(stage, width as usize))
        .collect();
    for workers in WORKER_COUNTS {
        let mut rig = Rig::new(workers);
        let ended: Vec<AtomicU32> = widths.iter().map(|_| AtomicU32::new(0)).collect();
        for call in 0..300 {
            rig.pool().for_each(&schedule, |task| {
                let stage = stage_of[task.get() as usize];
                for earlier in 0..stage {
                    assert_eq!(
                        ended[earlier].load(Ordering::Acquire),
                        widths[earlier],
                        "task {task} of stage {stage} started with stage {earlier} unfinished \
                         at {workers} workers, call {call}"
                    );
                }
                do_busy_work(task.get().wrapping_add(call));
                ended[stage].fetch_add(1, Ordering::Release);
            });
            for count in &ended {
                count.store(0, Ordering::Relaxed);
            }
        }
    }
}

#[test]
fn a_task_sees_every_write_of_the_earlier_stages() {
    // Stage 0 writes plain relaxed cells; stage 1 reads them all. Only the pool's ordering makes
    // the reads see the writes.
    let schedule = schedule_with_widths(&[6, 6]);
    for workers in WORKER_COUNTS {
        let mut rig = Rig::new(workers);
        let cells: Vec<AtomicU64> = (0..6).map(|_| AtomicU64::new(0)).collect();
        for call in 1..=300u64 {
            rig.pool().for_each(&schedule, |task| {
                let index = task.get() as usize;
                if index < 6 {
                    do_busy_work(task.get());
                    cells[index].store(call * 10 + index as u64, Ordering::Relaxed);
                } else {
                    for (cell, written) in cells.iter().enumerate() {
                        assert_eq!(
                            written.load(Ordering::Relaxed),
                            call * 10 + cell as u64,
                            "stage 1 missed a write of stage 0 at {workers} workers"
                        );
                    }
                }
            });
        }
    }
}
