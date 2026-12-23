//! A node that panics under the allocation gate fails its test with its message, and does not hang:
//! libtest's panic hook allocates the message while it holds std's backtrace lock, which the gate's
//! refusal would wait for forever.

use crate::rig::{BLOCK, FnProcessor, Rig};
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Declaration, Io};
use tutti_graph_spec::Port;

/// Set in the process that runs the failing body.
const CHILD: &str = "TUTTI_PANIC_UNDER_GATE";

/// The node's panic message.
const MESSAGE: &str = "this node panics under the gate";

/// The guard against a hang, far above what the failing test takes.
const GUARD: Duration = Duration::from_secs(120);

/// The body that is to fail: it renders a node that panics under the gate, then says it did not.
fn render_a_panic_under_the_gate() {
    let mut rig = Rig::new(0);
    let mut declaration = Declaration::new();
    let out = declaration.audio_output(ChannelMap::MONO);
    let node = rig.add(
        1,
        declaration,
        // A literal message: a formatted one is allocated before the hook takes the lock, so that
        // a refusal aborts where with a literal it hangs.
        FnProcessor(|_: &mut Io<'_, '_, f32>| panic!("this node panics under the gate")),
    );
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(node, out), output);
    rig.commit();
    rig.render_without_allocating(BLOCK);
    assert!(!rig.node_metrics(node).has_panicked(), "the node panicked");
}

#[test]
fn a_node_that_panics_under_the_gate_fails_its_test_and_does_not_hang() {
    if std::env::var_os(CHILD).is_some() {
        render_a_panic_under_the_gate();
        return;
    }
    // This test alone, in a process of its own: what it does there is fail.
    let (_, module) = module_path!().split_once("::").unwrap();
    let name =
        format!("{module}::a_node_that_panics_under_the_gate_fails_its_test_and_does_not_hang");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([name.as_str(), "--exact", "--test-threads=1"])
        .env(CHILD, "1")
        .env_remove("RUST_BACKTRACE")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut pipe = child.stdout.take().unwrap();
    // Read on another thread, so that a full pipe never stops the child.
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        pipe.read_to_string(&mut text).map(|_| text)
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > GUARD {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the panicking test hung");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let report = reader.join().unwrap().unwrap();
    // libtest's exit code of a failed test; an abort has none.
    assert_eq!(status.code(), Some(101), "{report}");
    assert!(report.contains(MESSAGE), "{report}");
}
