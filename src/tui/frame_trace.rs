use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::mpsc;

use tokio::task::JoinHandle;

pub(super) struct FrameTrace {
    tx: mpsc::Sender<(u128, usize)>,
    writer: JoinHandle<()>,
}

impl FrameTrace {
    pub(super) fn from_env() -> Option<Self> {
        if std::env::var_os("QSW_TRACE_FRAME").as_deref() != Some("1".as_ref()) {
            return None;
        }
        let path = std::env::temp_dir().join(format!("qsw-frames-{}.log", std::process::id()));
        let (tx, rx) = mpsc::channel::<(u128, usize)>();
        let writer = tokio::task::spawn_blocking(move || {
            let Ok(file) = File::create_new(path) else {
                return;
            };
            let mut output = BufWriter::new(file);
            for (elapsed_us, events) in rx {
                if writeln!(output, "frame_us={elapsed_us} events={events}").is_err() {
                    return;
                }
            }
            let _ = output.flush();
        });
        Some(Self { tx, writer })
    }

    pub(super) fn record(&self, elapsed_us: u128, events: usize) {
        let _ = self.tx.send((elapsed_us, events));
    }

    pub(super) async fn close(self) {
        drop(self.tx);
        let _ = self.writer.await;
    }
}
