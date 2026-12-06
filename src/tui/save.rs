//! 串行持久化配置，合并尚未开始保存的快照。

use std::sync::Arc;

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::models::AppConfig;
use crate::store::save_config;

use super::state::TuiMessage;

struct Snapshot {
    revision: u64,
    config: AppConfig,
}

pub(super) struct ConfigSaver {
    revision: u64,
    tx: watch::Sender<Option<Arc<Snapshot>>>,
    worker: JoinHandle<Result<(), String>>,
}

impl ConfigSaver {
    pub(super) fn new(messages: mpsc::UnboundedSender<TuiMessage>) -> Self {
        Self::with_writer(messages, save_config)
    }

    pub(super) fn with_writer(
        messages: mpsc::UnboundedSender<TuiMessage>,
        write: impl Fn(&AppConfig) -> anyhow::Result<()> + Send + Sync + 'static,
    ) -> Self {
        let (tx, mut rx) = watch::channel::<Option<Arc<Snapshot>>>(None);
        let write = Arc::new(write);
        let worker = tokio::spawn(async move {
            let mut last_result = Ok(());
            while rx.changed().await.is_ok() {
                let Some(snapshot) = rx.borrow_and_update().clone() else {
                    continue;
                };
                let revision = snapshot.revision;
                let write = Arc::clone(&write);
                last_result =
                    match tokio::task::spawn_blocking(move || write(&snapshot.config)).await {
                        Ok(result) => result.map_err(|err| format!("{err:#}")),
                        Err(err) => Err(err.to_string()),
                    };
                if let Err(error) = &last_result {
                    let _ = messages.send(TuiMessage::SaveFailed {
                        revision,
                        error: error.clone(),
                    });
                }
            }
            last_result
        });
        Self {
            revision: 0,
            tx,
            worker,
        }
    }

    pub(super) fn queue(&mut self, config: &AppConfig) {
        self.revision += 1;
        self.tx.send_replace(Some(Arc::new(Snapshot {
            revision: self.revision,
            config: config.clone(),
        })));
    }

    pub(super) fn is_latest(&self, revision: u64) -> bool {
        self.revision == revision
    }

    pub(super) async fn flush(self) -> anyhow::Result<()> {
        // A closed watch receiver still sees its last unseen value before returning Err.
        drop(self.tx);
        self.worker.await?.map_err(|error| anyhow::anyhow!(error))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc as blocking;
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;
    use crate::store::{load_config_from, save_config_to};

    #[tokio::test]
    async fn saver_serializes_writes_coalesces_pending_and_flushes_latest_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let write_path = path.clone();
        let (begin, mut started) = mpsc::unbounded_channel();
        let (release, gate) = blocking::channel();
        let gate = Mutex::new(gate);
        let (messages, mut feedback) = mpsc::unbounded_channel();
        let mut saver = ConfigSaver::with_writer(messages, move |cfg| {
            let value = cfg.settings.timeout_secs;
            begin.send(value).unwrap();
            if value == 11 {
                gate.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                anyhow::bail!("injected initial save error");
            }
            save_config_to(&write_path, cfg)
        });
        let mut cfg = AppConfig::default();
        cfg.settings.timeout_secs = 11;
        saver.queue(&cfg);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), started.recv())
                .await
                .unwrap(),
            Some(11)
        );
        cfg.settings.timeout_secs = 22;
        saver.queue(&cfg);
        cfg.settings.timeout_secs = 33;
        saver.queue(&cfg);
        assert!(
            started.try_recv().is_err(),
            "second write must wait for the first"
        );
        assert!(!saver.is_latest(1));
        release.send(()).unwrap();
        saver.flush().await.unwrap();
        assert_eq!(started.recv().await, Some(33));
        assert_eq!(started.recv().await, None);
        assert!(
            matches!(feedback.recv().await, Some(TuiMessage::SaveFailed { revision: 1, error })
            if error == "injected initial save error")
        );
        assert_eq!(load_config_from(&path).unwrap().settings.timeout_secs, 33);
    }

    #[tokio::test]
    async fn saver_flush_reports_error_when_final_snapshot_cannot_be_saved() {
        let (messages, mut feedback) = mpsc::unbounded_channel();
        let mut saver =
            ConfigSaver::with_writer(messages, |_| anyhow::bail!("injected final failure"));
        saver.queue(&AppConfig::default());
        assert_eq!(
            saver.flush().await.unwrap_err().to_string(),
            "injected final failure"
        );
        assert!(matches!(
            feedback.recv().await,
            Some(TuiMessage::SaveFailed { revision: 1, .. })
        ));
    }
}
