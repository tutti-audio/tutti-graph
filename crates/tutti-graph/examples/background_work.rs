//! A node that plays a sound it reads piece by piece, away from the audio thread.
//!
//! The "file" is a counter. The pieces read go to the node over a bounded channel of the standard
//! library, which the audio thread reads without waiting, and the node notifies its work when it
//! wants the next one.
//!
//! Run it with `cargo run -p tutti-graph --example background_work`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use tutti_graph::{
    AudioOutput, BackgroundWork, ChannelMap, Declaration, Due, Graph, Io, Node, NodeKey, Notifier,
    Port, PrepareContext, PrepareError, Processor, Readiness, Samples, Seconds, Wire, WorkContext,
    WorkError,
};

/// Frames of one piece.
const PIECE: usize = 256;
/// Pieces kept ahead of the node.
const AHEAD: usize = 4;

type Piece = Box<[f32; PIECE]>;

struct Player {
    /// The pieces in the channel.
    ready: Arc<AtomicUsize>,
    pieces: Option<(SyncSender<Piece>, Receiver<Piece>)>,
    reader: Option<Reader>,
}

struct PlayerProcessor {
    out: AudioOutput,
    ready: Arc<AtomicUsize>,
    pieces: Receiver<Piece>,
    /// Played pieces go back to be freed by the reader.
    spent: SyncSender<Piece>,
    piece: Option<Piece>,
    at: usize,
    /// The notifier of the work, which the work puts here.
    wake: Arc<OnceLock<Notifier>>,
}

/// The work: it reads the next piece while there is room.
struct Reader {
    ready: Arc<AtomicUsize>,
    pieces: SyncSender<Piece>,
    spent: Receiver<Piece>,
    wake: Arc<OnceLock<Notifier>>,
    next: usize,
}

impl Player {
    fn new() -> Self {
        Self {
            ready: Arc::default(),
            pieces: Some(mpsc::sync_channel(AHEAD)),
            reader: None,
        }
    }
}

impl Node<f32> for Player {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        let (sender, pieces) = self
            .pieces
            .take()
            .ok_or_else(|| PrepareError::Failed("a player is added once".into()))?;
        let (spent, returned) = mpsc::sync_channel(AHEAD + 1);
        let wake = Arc::<OnceLock<Notifier>>::default();
        self.reader = Some(Reader {
            ready: Arc::clone(&self.ready),
            pieces: sender,
            spent: returned,
            wake: Arc::clone(&wake),
            next: 0,
        });
        let processor = PlayerProcessor {
            out,
            ready: Arc::clone(&self.ready),
            pieces,
            spent,
            piece: None,
            at: 0,
            wake,
        };
        Ok((declaration, Box::new(processor)))
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        Some(Box::new(self.reader.take()?))
    }

    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        Some(Box::new(Filled(Arc::clone(&self.ready))))
    }
}

/// The node can start once a piece is read.
struct Filled(Arc<AtomicUsize>);

impl Readiness for Filled {
    fn is_prepared(&self, _: u64) -> bool {
        self.0.load(Ordering::Acquire) > 0
    }
}

impl Processor<f32> for PlayerProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let frames = io.block_frames().get();
        let mut out = io.audio_output(self.out);
        for sample in &mut out.plane_mut(0)[..frames] {
            if self.piece.is_none() {
                self.piece = self.pieces.try_recv().ok();
                self.at = 0;
                if self.piece.is_some() {
                    self.ready.fetch_sub(1, Ordering::AcqRel);
                }
            }
            *sample = self.piece.as_ref().map_or(0.0, |piece| piece[self.at]);
            self.at += 1;
            if self.at == PIECE
                && let Some(piece) = self.piece.take()
            {
                // There is room for every piece there is, so this frees nothing.
                let _ = self.spent.try_send(piece);
                if let Some(notifier) = self.wake.get() {
                    notifier.notify();
                }
            }
        }
    }
}

impl BackgroundWork for Reader {
    fn due(&mut self, cx: &mut WorkContext<'_>) -> Due {
        self.wake.get_or_init(|| cx.notifier().clone());
        let ready = self.ready.load(Ordering::Acquire);
        if ready < AHEAD {
            // How long the pieces read last, at 48 kHz.
            let runs_out = Seconds::new((ready * PIECE) as f64 / 48_000.0);
            Due::Now { runs_out }
        } else {
            Due::After {
                wait: Duration::from_millis(100),
                runs_out: None,
            }
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        self.spent.try_iter().for_each(drop);
        // Here a real node reads its file, which may take as long as it takes.
        let value = (self.next % 100) as f32 / 100.0;
        self.next += 1;
        self.ready.fetch_add(1, Ordering::AcqRel);
        self.pieces
            .try_send(Box::new([value; PIECE]))
            .map_err(|_| WorkError::new("the player is gone"))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // The app's threads do the work. `run` returns when the graph is dropped.
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let work = parts.work.clone();
            thread::spawn(move || work.run(|key, error| eprintln!("{key:?}: {error}")))
        })
        .collect();

    let player = NodeKey::new(1);
    let [out] = graph
        .add(player, Player::new())?
        .audio_outputs()
        .indices()?;
    let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    graph.connect(Wire::audio(Port::new(player, out), speaker))?;
    graph.commit()?;
    while !graph.is_prepared(0) {
        thread::sleep(Duration::from_millis(1));
    }

    // In place of a sound card.
    let mut heard = Vec::new();
    for _ in 0..40 {
        renderer.render(Samples::new(128), |_, _, planes| {
            heard.extend_from_slice(planes.plane(0));
        });
        thread::sleep(Duration::from_millis(3));
    }
    println!("{} frames, the last at {:?}", heard.len(), heard.last());

    drop(graph);
    for thread in threads {
        thread.join().map_err(|_| "a thread panicked")?;
    }
    Ok(())
}
