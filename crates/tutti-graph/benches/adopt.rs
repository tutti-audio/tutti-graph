//! The first block after a commit, which adopts the new plan, on the random graph with event and
//! delayed wires.

mod rig;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use rig::{Rig, Shape};
use std::time::{Duration, Instant};

const FRAMES: usize = 64;

fn adopt(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("adopt/dag_events");
    for nodes in [100, 1000] {
        let mut rig = Rig::new(Shape::DagEvents, nodes, FRAMES, 0);
        group.bench_function(BenchmarkId::from_parameter(format!("n{nodes}")), |b| {
            b.iter_custom(|iters| {
                let mut total = Duration::ZERO;
                for _ in 0..iters {
                    rig.edit();
                    rig.graph.commit().unwrap();
                    let start = Instant::now();
                    rig.render();
                    total += start.elapsed();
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
    targets = adopt
}
criterion_main!(benches);
