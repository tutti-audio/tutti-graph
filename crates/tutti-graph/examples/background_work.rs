//! A node that plays a sound it reads piece by piece, away from the audio thread.
//!
//! The "file" is a counter. The pieces read go to the node over a bounded channel of the standard
//! library, which the audio thread reads without waiting, and the node notifies its work when it
//! wants the next one.
//!
//! Run it with `cargo run -p tutti-graph --example background_work`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::Duration;

use tutti_graph::{
    AudioOutput, BackgroundWork, ChannelMap, Declaration, Due, Graph, Io, Node, NodeKey, Notifier,
    Port, PrepareContext, PrepareError, Processor, Readiness, Samples, Seconds, Wire, WorkContext,
    WorkError,
};

/// Frames of one piece.
const PIECE_FRAMES: usize = 256;
/// Pieces kept ahead of the node.
const MAX_QUEUED_PIECES: usize = 4;

type Piece = Box<[f32; PIECE_FRAMES]>;

struct Player {
    /// The pieces in the channel.
    queued_piece_count: Arc<AtomicUsize>,
    piece_channel: Option<(SyncSender<Piece>, Receiver<Piece>)>,
    piece_reader: Option<PieceReader>,
}

struct PlayerProcessor {
    out: AudioOutput,
    queued_piece_count: Arc<AtomicUsize>,
    piece_receiver: Receiver<Piece>,
    /// Played pieces go back to be freed by the reader.
    played_sender: SyncSender<Piece>,
    current_piece: Option<Piece>,
    piece_position: usize,
    /// Asks the queue for the work.
    work_notifier: Notifier,
}

/// The work: it reads the next piece while there is room.
struct PieceReader {
    queued_piece_count: Arc<AtomicUsize>,
    piece_sender: SyncSender<Piece>,
    played_receiver: Receiver<Piece>,
    pieces_read: usize,
}

impl Player {
    fn new() -> Self {
        Self {
            queued_piece_count: Arc::default(),
            piece_channel: Some(mpsc::sync_channel(MAX_QUEUED_PIECES)),
            piece_reader: None,
        }
    }
}

impl Node<f32> for Player {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        let (sender, piece_receiver) = self
            .piece_channel
            .take()
            .ok_or_else(|| PrepareError::Failed("a player is added once".into()))?;
        let (played_sender, played_receiver) = mpsc::sync_channel(MAX_QUEUED_PIECES + 1);
        self.piece_reader = Some(PieceReader {
            queued_piece_count: Arc::clone(&self.queued_piece_count),
            piece_sender: sender,
            played_receiver,
            pieces_read: 0,
        });
        let processor = PlayerProcessor {
            out,
            queued_piece_count: Arc::clone(&self.queued_piece_count),
            piece_receiver,
            played_sender,
            current_piece: None,
            piece_position: 0,
            work_notifier: cx.notifier(),
        };
        Ok((declaration, Box::new(processor)))
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        Some(Box::new(self.piece_reader.take()?))
    }

    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        Some(Box::new(FirstPieceRead(Arc::clone(
            &self.queued_piece_count,
        ))))
    }
}

/// The node can start once a piece is read.
struct FirstPieceRead(Arc<AtomicUsize>);

impl Readiness for FirstPieceRead {
    fn is_ready(&self) -> bool {
        self.0.load(Ordering::Acquire) > 0
    }
}

impl Processor<f32> for PlayerProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let frames = io.block_frames().get();
        let mut out = io.audio_output(self.out);
        for sample in &mut out.plane_mut(0)[..frames] {
            if self.current_piece.is_none() {
                self.current_piece = self.piece_receiver.try_recv().ok();
                self.piece_position = 0;
                if self.current_piece.is_some() {
                    self.queued_piece_count.fetch_sub(1, Ordering::AcqRel);
                }
            }
            *sample = self
                .current_piece
                .as_ref()
                .map_or(0.0, |piece| piece[self.piece_position]);
            self.piece_position += 1;
            if self.piece_position == PIECE_FRAMES
                && let Some(piece) = self.current_piece.take()
            {
                // There is room for every piece there is, so this frees nothing.
                let _ = self.played_sender.try_send(piece);
                self.work_notifier.notify();
            }
        }
    }
}

impl BackgroundWork for PieceReader {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        let queued = self.queued_piece_count.load(Ordering::Acquire);
        if queued < MAX_QUEUED_PIECES {
            // How long the pieces read last, at 48 kHz.
            let time_left = Seconds::new((queued * PIECE_FRAMES) as f64 / 48_000.0);
            Due::Now { time_left }
        } else {
            Due::After {
                wait: Duration::from_millis(100),
                time_left: None,
            }
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        self.played_receiver.try_iter().for_each(drop);
        // Here a real node reads its file, which may take as long as it takes.
        let value = (self.pieces_read % 100) as f32 / 100.0;
        self.pieces_read += 1;
        self.queued_piece_count.fetch_add(1, Ordering::AcqRel);
        self.piece_sender
            .try_send(Box::new([value; PIECE_FRAMES]))
            .map_err(|_| WorkError::new("the player is gone"))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // The app's threads do the work. `run` returns when the graph is dropped.
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let work = parts.work_queue.clone();
            thread::spawn(move || {
                work.run(|failure| eprintln!("{:?}: {}", failure.key(), failure.error()));
            })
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
    while !graph.is_ready() {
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
