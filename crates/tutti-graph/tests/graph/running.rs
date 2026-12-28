//! Which commit the renderer plays, since which frame, and the notice of it.

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Waker};

use assert_no_alloc::assert_no_alloc;
use tutti_graph::{ChannelMap, Frame, Generation, Graph, NodeKey, Notifiers, Running, Samples};

#[test]
fn since_is_the_first_frame_the_commit_played() {
    let parts = Graph::<f32>::builder().workers(0).build().unwrap();
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    let render = |renderer: &mut tutti_graph::Renderer<f32>, frames| {
        assert_no_alloc(|| renderer.render(Samples::new(frames), |_, _, _| {}));
    };
    assert_eq!(graph.running().since.get(), 0);
    assert_eq!(graph.running().generation, Generation::new(0));

    graph.add_output(NodeKey::new(0), ChannelMap::MONO).unwrap();
    let first = graph.commit().unwrap().generation;
    render(&mut renderer, 64);
    render(&mut renderer, 64);
    assert_eq!(
        graph.running(),
        Running {
            generation: first,
            since: Frame::new(0)
        }
    );

    graph.add_output(NodeKey::new(1), ChannelMap::MONO).unwrap();
    let second = graph.commit().unwrap().generation;
    assert_eq!(graph.running().generation, first);
    render(&mut renderer, 40);
    render(&mut renderer, 40);
    let running = graph.running();
    assert_eq!((running.generation, running.since.get()), (second, 128));
}

#[test]
fn the_commit_notifier_is_notified_once_for_each_commit_taken() {
    let parts = Graph::<f32>::builder().workers(0).build().unwrap();
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, mut listener) = notifiers.notifier();
    graph.add_change_notifier(notifier);
    let mut was_notified = move || {
        notifiers.tick();
        let mut cx = Context::from_waker(Waker::noop());
        pin!(listener.notified()).poll(&mut cx).is_ready()
    };
    for key in 0..3 {
        graph
            .add_output(NodeKey::new(key), ChannelMap::MONO)
            .unwrap();
        graph.commit().unwrap();
        assert!(!was_notified(), "not taken yet");
        assert_no_alloc(|| renderer.render(Samples::new(64), |_, _, _| {}));
        assert!(was_notified());
        assert_no_alloc(|| renderer.render(Samples::new(64), |_, _, _| {}));
        assert!(!was_notified(), "once a commit");
    }
}
