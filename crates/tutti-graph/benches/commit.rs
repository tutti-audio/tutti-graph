//! `commit()` after a one-wire edit on the random graph with event and delayed wires.

mod rig;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use rig::{Rig, Shape};
use std::time::{Duration, Instant};

const FRAMES: usize = 64;

fn commit(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("commit/dag_events");
    for nodes in [100, 1000, 5000] {
        let mut rig = Rig::new(Shape::DagEvents, nodes, FRAMES, 0);
        group.bench_function(BenchmarkId::from_parameter(format!("n{nodes}")), |b| {
            b.iter_custom(|iters| {
                let mut total = Duration::ZERO;
                for _ in 0..iters {
                    rig.edit();
                    let start = Instant::now();
                    rig.graph.commit().unwrap();
                    total += start.elapsed();
                    // The renderer adopts the plan, so the next commit is not in flight.
                    rig.render();
                    rig.graph.reclaim();
                }
                total
            });
        });
    }
    group.finish();
}

criterion_group! {
    name = benches;
    config = rig::criterion();
    targets = commit
}
criterion_main!(benches);
