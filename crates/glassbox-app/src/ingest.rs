//! The ingest pipeline: IPC envelopes → [`Normalizer`] → events for the UI thread.
//!
//! ```text
//! IPC accept/conn threads ─┐                     ┌─► UI thread (drains ≤ MAX_DRAIN_PER_FRAME)
//! OTLP receiver ───────────┼─► envelopes (8192) ─► ingest thread ─► messages (16384)
//! ```
//!
//! Producers are never blocked: the IPC server and OTLP receiver use `try_send` and count drops.
//! The ingest thread may block on the bounded message channel when the UI falls behind; that
//! back-pressure only fills the envelope queue, which then drops new envelopes.

use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender, bounded};
use glassbox_core::event::Event;
use glassbox_core::normalize::{FileReader, Normalizer};
use glassbox_core::protocol::{ControlPayload, Envelope, Source};

/// Capacity of the envelope queue between IPC/OTLP threads and the ingest thread.
pub const ENVELOPE_QUEUE: usize = 8192;
/// Capacity of the message queue between the ingest thread and the UI thread.
pub const EVENT_QUEUE: usize = 16384;
/// Most messages the UI thread folds into the model per frame.
pub const MAX_DRAIN_PER_FRAME: usize = 4000;
/// Largest file the disk reader returns (the normaliser shows whole files after edits).
pub const MAX_DISK_READ_BYTES: u64 = 2 * 1024 * 1024;

/// What the ingest thread hands to the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum UiMsg {
    /// A normalised event to fold into the model.
    Event(Box<Event>),
    /// A second app instance asked us to come to the front.
    Focus,
    /// A control `reset` (clear everything).
    Reset,
}

/// Wakes the UI thread (implemented with `egui::Context::request_repaint` in the app).
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Handle to the running ingest thread.
pub struct Ingest {
    /// Producers (IPC server, OTLP receiver) send envelopes here.
    pub envelopes: Sender<Envelope>,
    /// The UI thread drains this.
    pub messages: Receiver<UiMsg>,
    _thread: Option<JoinHandle<()>>,
}

impl Ingest {
    /// Starts the ingest thread. `read_files` gates the disk reader at runtime.
    pub fn spawn(read_files: Arc<AtomicBool>, wake: Waker) -> Ingest {
        let (env_tx, env_rx) = bounded::<Envelope>(ENVELOPE_QUEUE);
        let (msg_tx, msg_rx) = bounded::<UiMsg>(EVENT_QUEUE);
        let normalizer = Normalizer::new().with_file_reader(disk_reader(read_files));
        let thread = std::thread::Builder::new()
            .name("glassbox-ingest".into())
            .spawn(move || run_ingest(normalizer, &env_rx, &msg_tx, &wake))
            .map_err(|e| log::error!("cannot start ingest thread: {e}"))
            .ok();
        Ingest {
            envelopes: env_tx,
            messages: msg_rx,
            _thread: thread,
        }
    }
}

/// Builds the file reader handed to the normaliser: reads a regular file of at most
/// [`MAX_DISK_READ_BYTES`] that is valid UTF-8, only while `enabled` is set.
pub fn disk_reader(enabled: Arc<AtomicBool>) -> FileReader {
    Box::new(move |path: &str| {
        if !enabled.load(Ordering::Relaxed) {
            return None;
        }
        read_text_file_limited(Path::new(path), MAX_DISK_READ_BYTES)
    })
}

/// Reads `path` if it is a regular file no larger than `max` bytes and valid UTF-8.
pub fn read_text_file_limited(path: &Path, max: u64) -> Option<String> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    // `take` guards against the file growing between `metadata` and `read`.
    file.take(max + 1).read_to_end(&mut buf).ok()?;
    if u64::try_from(buf.len()).unwrap_or(u64::MAX) > max {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn run_ingest(
    mut normalizer: Normalizer,
    env_rx: &Receiver<Envelope>,
    msg_tx: &Sender<UiMsg>,
    wake: &Waker,
) {
    while let Ok(first) = env_rx.recv() {
        let mut pending = Some(first);
        // Process whatever is queued, then wake the UI once per batch.
        let mut batch = 0usize;
        while let Some(env) = pending.take().or_else(|| env_rx.try_recv().ok()) {
            for msg in process_envelope(&mut normalizer, &env) {
                if msg_tx.send(msg).is_err() {
                    return; // UI gone: shut down.
                }
            }
            batch += 1;
            if batch >= 256 {
                wake();
                batch = 0;
            }
        }
        wake();
    }
}

/// Turns one envelope into UI messages. Control envelopes are handled here (never normalised).
pub fn process_envelope(normalizer: &mut Normalizer, env: &Envelope) -> Vec<UiMsg> {
    if env.src == Source::Control {
        return match serde_json::from_value::<ControlPayload>(env.payload.clone()) {
            Ok(ControlPayload::Focus) => vec![UiMsg::Focus],
            Ok(ControlPayload::Reset) => vec![UiMsg::Reset],
            Ok(ControlPayload::Ping) => Vec::new(),
            // TODO(multichat spec 1.5 / 2): watch or unwatch the chat (app side, not built yet); a
            // missing session resolves with `glassbox_core::watch::watch_target`.
            Ok(ControlPayload::Watch { .. }) => Vec::new(),
            Err(e) => {
                log::debug!("ignoring malformed control payload: {e}");
                Vec::new()
            }
        };
    }
    // The normaliser promises not to panic, but a bug there must not take the pipeline down.
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| normalizer.normalize(env)));
    match result {
        Ok(events) => events
            .into_iter()
            .map(|e| UiMsg::Event(Box::new(e)))
            .collect(),
        Err(_) => {
            log::error!("normaliser panicked on a {:?} envelope; dropped", env.src);
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glassbox_core::model::Model;
    use glassbox_core::protocol::{Direction, McpToolPayload};
    use serde_json::json;
    use std::time::Duration;

    fn sample_envelopes() -> Vec<Envelope> {
        let mut v = vec![
            Envelope::new(
                Source::Hook,
                json!({"hook_event_name":"SessionStart","session_id":"s1","cwd":"/tmp/x","source":"startup"}),
            ),
            Envelope::new(
                Source::Hook,
                json!({"hook_event_name":"PreToolUse","session_id":"s1","tool_name":"Write","tool_use_id":"t1",
                       "tool_input":{"file_path":"/tmp/x/a.rs","content":"fn main() {}\n"}}),
            ),
            Envelope::new(
                Source::Hook,
                json!({"hook_event_name":"PostToolUse","session_id":"s1","tool_name":"Write","tool_use_id":"t1",
                       "tool_input":{"file_path":"/tmp/x/a.rs"},"tool_response":{"success":true}}),
            ),
            Envelope::new(
                Source::Mcp,
                serde_json::to_value(McpToolPayload {
                    tool: "scene_apply".into(),
                    arguments: json!({"ops":[{"op":"add","id":"a","shape":"cube"}]}),
                })
                .unwrap(),
            ),
            Envelope::new(Source::Otel, json!({"resourceLogs":[]})),
            Envelope::new(
                Source::Demo,
                json!({"tool":"status_note","arguments":{"text":"hi"}}),
            ),
            Envelope::new(Source::Hook, json!("not an object")),
            Envelope::new(Source::Hook, json!(null)),
            Envelope::control(&ControlPayload::Ping),
        ];
        let mut p = Envelope::new(
            Source::Proxy,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        );
        p.server = Some("blender".into());
        p.dir = Some(Direction::ClientToServer);
        v.push(p);
        v
    }

    #[test]
    fn pipeline_feeds_model_without_panicking() {
        let mut normalizer =
            Normalizer::new().with_file_reader(disk_reader(Arc::new(AtomicBool::new(true))));
        let mut model = Model::new(1000);
        for env in sample_envelopes() {
            for msg in process_envelope(&mut normalizer, &env) {
                match msg {
                    UiMsg::Event(e) => {
                        model.push(*e);
                    }
                    UiMsg::Reset => model.clear(),
                    UiMsg::Focus => {}
                }
            }
        }
        // Derived views must be callable whatever the normaliser produced.
        let _ = model.files_by_recency();
        let _ = model.activity_histogram(60, 300_000, glassbox_core::now_ms());
        let replay = model.replay_until(model.last_seq());
        assert_eq!(replay.last_seq(), model.last_seq());
    }

    #[test]
    fn control_messages_are_not_normalised() {
        let mut n = Normalizer::new();
        assert_eq!(
            process_envelope(&mut n, &Envelope::control(&ControlPayload::Focus)),
            vec![UiMsg::Focus]
        );
        assert_eq!(
            process_envelope(&mut n, &Envelope::control(&ControlPayload::Reset)),
            vec![UiMsg::Reset]
        );
        assert!(process_envelope(&mut n, &Envelope::control(&ControlPayload::Ping)).is_empty());
        assert!(
            process_envelope(
                &mut n,
                &Envelope::new(Source::Control, json!({"cmd":"bogus"}))
            )
            .is_empty()
        );
    }

    #[test]
    fn threaded_ingest_delivers_focus() {
        let ingest = Ingest::spawn(Arc::new(AtomicBool::new(false)), Arc::new(|| {}));
        ingest
            .envelopes
            .send(Envelope::control(&ControlPayload::Focus))
            .unwrap();
        for env in sample_envelopes() {
            ingest.envelopes.send(env).unwrap();
        }
        let first = ingest
            .messages
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(first, UiMsg::Focus);
    }

    #[test]
    fn disk_reader_limits() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("a.txt");
        std::fs::write(&small, "hello").unwrap();
        let bin = dir.path().join("b.bin");
        std::fs::write(&bin, [0xff, 0xfe, 0x00, 0x80]).unwrap();
        let big = dir.path().join("c.txt");
        std::fs::write(&big, "x".repeat(100)).unwrap();

        assert_eq!(read_text_file_limited(&small, 10).as_deref(), Some("hello"));
        assert_eq!(read_text_file_limited(&bin, 10), None);
        assert_eq!(read_text_file_limited(&big, 10), None);
        assert_eq!(read_text_file_limited(dir.path(), 10), None);
        assert_eq!(read_text_file_limited(Path::new(""), 10), None);

        let enabled = Arc::new(AtomicBool::new(true));
        let reader = disk_reader(Arc::clone(&enabled));
        assert_eq!(reader(&small.to_string_lossy()).as_deref(), Some("hello"));
        enabled.store(false, Ordering::Relaxed);
        assert_eq!(reader(&small.to_string_lossy()), None);
    }
}
