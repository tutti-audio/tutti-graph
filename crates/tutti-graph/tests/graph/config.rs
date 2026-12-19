//! The render settings a graph is built with.

use tutti_graph::{Graph, GraphBuildError, RenderConfigError, RenderMode, SampleRate};

#[test]
fn a_graph_is_built_with_the_default_settings_unless_told_otherwise() {
    let parts = Graph::<f32>::builder().workers(0).build().unwrap();
    let config = parts.graph.config();
    assert_eq!(config.sample_rate(), SampleRate::HZ_48000);
    assert_eq!(config.max_block().get(), 512);
    assert_eq!(config.mode(), RenderMode::Realtime);

    let parts = Graph::<f32>::builder()
        .sample_rate(SampleRate::HZ_44100)
        .max_block(96)
        .mode(RenderMode::Offline)
        .workers(0)
        .build()
        .unwrap();
    let config = parts.graph.config();
    assert_eq!(config.sample_rate(), SampleRate::HZ_44100);
    assert_eq!(config.max_block().get(), 96);
    assert_eq!(config.mode(), RenderMode::Offline);
}

#[test]
fn a_largest_block_of_no_frames_is_refused_by_name() {
    let error = Graph::<f32>::builder()
        .max_block(0)
        .workers(0)
        .build()
        .unwrap_err();
    assert!(matches!(
        error,
        GraphBuildError::Config(RenderConfigError::MaxBlock(0))
    ));
}
