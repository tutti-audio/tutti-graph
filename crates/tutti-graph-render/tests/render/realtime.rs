//! The mode every participant works in: denormals flushed, and inside a real-time scope when the
//! graph was prepared to render in real time.

use crate::rig::{BLOCK, FnProcessor, Rig, declare};
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_graph_node::{Io, RenderConfig, RenderMode};
use tutti_rt_scope::RealtimeScope;
use tutti_units::Samples;

/// Calls of the nodes and of the output callback, and how many of each found the thread inside a
/// real-time scope and found a subnormal product flushed to zero.
#[derive(Default)]
struct Seen {
    calls: AtomicUsize,
    inside: AtomicUsize,
    flushed: AtomicUsize,
    output_calls: AtomicUsize,
    output_inside: AtomicUsize,
    output_flushed: AtomicUsize,
}

/// Half the smallest normal `f32`: a subnormal, which is zero when denormals are flushed.
fn subnormal() -> f32 {
    black_box(f32::MIN_POSITIVE) * black_box(0.5)
}

/// Renders 100 blocks of 16 independent sources into one output, each recording what it sees, so
/// the workers take part in every block.
fn render(mode: RenderMode, workers: usize) -> Arc<Seen> {
    let config = RenderConfig::new(
        RenderConfig::DEFAULT_SAMPLE_RATE,
        MaxBlock::new(Samples::new(BLOCK)).unwrap(),
        mode,
    );
    let mut rig = Rig::with_config(workers, config);
    let seen = Arc::new(Seen::default());
    let output = rig.output(100, ChannelMap::MONO);
    for key in 1..=16 {
        let declaration = declare().audio_output(ChannelMap::MONO).build().unwrap();
        let [out] = declaration.audio_outputs().indices().unwrap();
        let seen = Arc::clone(&seen);
        let node = rig.add(
            key,
            declaration,
            FnProcessor(move |io: &mut Io<'_, '_, f32>| {
                seen.calls.fetch_add(1, Ordering::Relaxed);
                if RealtimeScope::is_inside() {
                    seen.inside.fetch_add(1, Ordering::Relaxed);
                }
                if subnormal() == 0.0 {
                    seen.flushed.fetch_add(1, Ordering::Relaxed);
                }
                io.audio_output(out).plane_mut(0).fill(0.0);
            }),
        );
        rig.audio(tutti_graph_spec::Port::new(node, out), output);
    }
    rig.commit();
    for _ in 0..100 {
        rig.renderer
            .render(tutti_units::Samples::new(BLOCK), |_, _, _| {
                seen.output_calls.fetch_add(1, Ordering::Relaxed);
                if RealtimeScope::is_inside() {
                    seen.output_inside.fetch_add(1, Ordering::Relaxed);
                }
                if subnormal() == 0.0 {
                    seen.output_flushed.fetch_add(1, Ordering::Relaxed);
                }
            });
    }
    seen
}

#[test]
fn a_realtime_render_calls_every_node_and_the_output_callback_inside_a_realtime_scope_and_an_offline_one_none()
 {
    for workers in [0, 2] {
        let realtime = render(RenderMode::Realtime, workers);
        let calls = realtime.calls.load(Ordering::Relaxed);
        assert_eq!(calls, 16 * 100, "{workers} workers");
        assert_eq!(
            realtime.inside.load(Ordering::Relaxed),
            calls,
            "{workers} workers"
        );
        assert_eq!(realtime.output_calls.load(Ordering::Relaxed), 100);
        assert_eq!(realtime.output_inside.load(Ordering::Relaxed), 100);
        let offline = render(RenderMode::Offline, workers);
        assert_eq!(offline.calls.load(Ordering::Relaxed), 16 * 100);
        assert_eq!(
            offline.inside.load(Ordering::Relaxed),
            0,
            "{workers} workers"
        );
        assert_eq!(offline.output_inside.load(Ordering::Relaxed), 0);
    }
    assert!(!RealtimeScope::is_inside());
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn every_node_call_and_the_output_callback_flush_denormals_and_the_calling_thread_gets_its_mode_back()
 {
    assert_ne!(subnormal(), 0.0);
    for workers in [0, 2] {
        for mode in [RenderMode::Realtime, RenderMode::Offline] {
            let seen = render(mode, workers);
            let calls = seen.calls.load(Ordering::Relaxed);
            assert_eq!(calls, 16 * 100);
            assert_eq!(
                seen.flushed.load(Ordering::Relaxed),
                calls,
                "{mode:?}, {workers} workers"
            );
            assert_eq!(seen.output_flushed.load(Ordering::Relaxed), 100);
            assert_ne!(subnormal(), 0.0, "{mode:?}, {workers} workers");
        }
    }
}

/// Whether dropping `value` inside a real-time scope panics.
fn drop_inside_a_block_panics<T>(value: T) -> bool {
    let _block = RealtimeScope::enter();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(value))).is_err()
}

#[test]
fn an_instance_or_a_node_state_dropped_inside_a_block_panics_in_a_debug_build() {
    let mut rig = Rig::new(0);
    let declaration = declare().audio_output(ChannelMap::MONO).build().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let node = rig.add(1, declaration, FnProcessor(|_: &mut Io<'_, '_, f32>| {}));
    let output = rig.output(2, ChannelMap::MONO);
    rig.audio(tutti_graph_spec::Port::new(node, out), output);
    let instance = rig.build().unwrap();
    assert_eq!(drop_inside_a_block_panics(instance), cfg!(debug_assertions));
    // A node's state carries the guard through its metric writers.
    let (state, _metrics) = tutti_graph_render::NodeState::<f32>::new(Box::new(FnProcessor(
        |_: &mut Io<'_, '_, f32>| {},
    )));
    assert_eq!(drop_inside_a_block_panics(state), cfg!(debug_assertions));
}
