# tutti-graph-transport

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml)

Play, stop and move through a song, and let the nodes of an audio graph follow it.

- Send play, stop, seek, loop and tempo changes, timed to a frame, a beat or a bar.
- Every node changes on the same frame.
- Inside a plugin, follow the transport of the host.
- Lock the position of a wave or a sweep to the beats of the song.

The graph that runs the nodes is [tutti-graph](https://github.com/tutti-audio/tutti-graph).

## Example

```toml
[dependencies]
tutti-graph-transport = { git = "https://github.com/tutti-audio/tutti-graph" }
tutti-music = { git = "https://github.com/tutti-audio/tutti-units" }
tutti-tempo = { git = "https://github.com/tutti-audio/tutti-units" }
```

Your program moves the song, and asks where it is:

```rust
use tutti_graph_transport::TransportPublisher;
use tutti_graph_transport::tutti_timeline::{At, Command, Transport};
use tutti_graph_transport::tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tempo = TempoMap::constant(Bpm::new(120.0).ok_or("no tempo")?);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    let mut transport = TransportPublisher::new(start);

    // Play from frame 0, of which no node has computed any yet.
    transport.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    transport.advance(Frame::new(24_000));

    // Half a second on, at 120 beats a minute, is beat 1.
    let position = transport.position_at(Frame::new(24_000)).ok_or("too long ago")?;
    assert_eq!(position.beat, Beat::new(1.0));
    Ok(())
}
```

A node takes `&transport` in its `prepare` and reads it with `SyncedTransport`. The [documentation of the crate](https://github.com/tutti-audio/tutti-graph/blob/main/crates/tutti-graph-transport/src/lib.rs) says which type to use for what. Build it with `cargo doc --open -p tutti-graph-transport`.

The crate needs the standard library, 64-bit atomics and Rust 1.100 or later.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
