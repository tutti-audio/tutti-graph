//! One block of a committed graph in steady state: the chain, the wide mixer and the random graphs,
//! at 0, 1 and 3 workers.

mod rig;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use rig::{Rig, Shape, WORKERS};

const FRAMES: [usize; 2] = [64, 512];

fn render(criterion: &mut Criterion) {
    let cases = [
        (Shape::Chain, &[100, 1000, 5000][..]),
        (Shape::Mixer, &[100, 1000][..]),
        (Shape::Dag, &[100, 1000][..]),
        (Shape::DagEvents, &[100, 1000][..]),
        (Shape::Gated, &[100, 1000][..]),
        (Shape::EventDelay, &[60, 600][..]),
        (Shape::EventTaps, &[60, 600][..]),
    ];
    for (shape, sizes) in cases {
        let mut group = criterion.benchmark_group(format!("render/{}", shape.name()));
        for &nodes in sizes {
            for frames in FRAMES {
                for workers in WORKERS {
                    let mut rig = Rig::new(shape, nodes, frames, workers);
                    let id = format!("n{nodes}_f{frames}_w{workers}");
                    group.bench_function(BenchmarkId::from_parameter(id), |b| {
                        b.iter(|| rig.render());
                    });
                }
            }
        }
        group.finish();
    }
}

criterion_group! {
    name = benches;
    config = rig::criterion();
    targets = render
}
criterion_main!(benches);
