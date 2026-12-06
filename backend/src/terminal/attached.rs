use super::*;
use anyhow::{bail, Context};
use parking_lot::Mutex;
use serde::Serialize;
use std::time::Duration;
use std::{collections::HashMap, sync::Arc};
use tauri::ipc::Channel;
use tokio::sync::watch;

#[derive(Serialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum TerminalEvent {
    Data { sequence: u64, data: Vec<u8> },
    Exit { reason: String },
}

struct AttachedSession {
    input: mpsc::Sender<Input>,
    cancel: CancellationToken,
    rendered: watch::Sender<u64>,
}

#[derive(Default)]
pub(crate) struct TerminalSessions {
    attached: Arc<Mutex<HashMap<String, Arc<AttachedSession>>>>,
}

impl TerminalSessions {
    pub(crate) fn attach(
        &self,
        id: String,
        mut io: SessionIo,
        channel: Channel<TerminalEvent>,
        activity: impl Send + 'static,
    ) -> Result<()> {
        let (rendered, mut receipt) = watch::channel(0u64);
        let entry = Arc::new(AttachedSession {
            input: io.input.clone(),
            cancel: io.cancel.clone(),
            rendered,
        });
        let attached = self.attached.clone();
        {
            let mut sessions = attached.lock();
            ensure!(sessions.len() < 32, "已达到终端标签上限");
            ensure!(!sessions.contains_key(&id), "终端会话已存在");
            sessions.insert(id.clone(), entry.clone());
        }
        tauri::async_runtime::spawn(async move {
            let _activity = activity;
            let mut sequence = 0;
            let reason = loop {
                let output = tokio::select! {
                    biased;
                    _ = io.cancel.cancelled() => break "会话已关闭".to_string(),
                    output = io.output.recv() => output,
                };
                match output {
                    Some(Output::Data(data)) => {
                        sequence += 1;
                        if channel
                            .send(TerminalEvent::Data { sequence, data })
                            .is_err()
                        {
                            break "终端界面已关闭".to_string();
                        }
                        // Channel 会立即排队，必须等 xterm 消费后才能继续向 WebView 发送。
                        tokio::select! {
                            _ = io.cancel.cancelled() => break "会话已关闭".to_string(),
                            result = tokio::time::timeout(
                                Duration::from_secs(10),
                                receipt.wait_for(|seen| *seen >= sequence),
                            ) => {
                                match result {
                                    Ok(Ok(_)) => (),
                                    Ok(Err(_)) => break "终端界面已关闭".to_string(),
                                    Err(_) => break "终端界面未确认输出，已结束会话".to_string(),
                                }
                            }
                        }
                    }
                    Some(Output::Exit { reason }) => break reason,
                    None => break "终端连接已断开".to_string(),
                }
            };
            let _ = channel.send(TerminalEvent::Exit { reason });
            let mut sessions = attached.lock();
            if sessions
                .get(&id)
                .is_some_and(|current| Arc::ptr_eq(current, &entry))
            {
                sessions.remove(&id);
            }
        });
        Ok(())
    }

    fn session(&self, id: &str) -> Result<Arc<AttachedSession>> {
        self.attached
            .lock()
            .get(id)
            .cloned()
            .context("终端会话已关闭")
    }

    pub(crate) async fn write(&self, id: &str, data: Vec<u8>) -> Result<()> {
        ensure!(data.len() <= 64 * 1024, "单次终端输入过长");
        self.send(id, Input::Data(data)).await
    }

    pub(crate) async fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<()> {
        validate_size(cols, rows)?;
        self.send(id, Input::Resize { cols, rows }).await
    }

    async fn send(&self, id: &str, message: Input) -> Result<()> {
        let session = self.session(id)?;
        tokio::select! {
            biased;
            _ = session.cancel.cancelled() => bail!("终端会话已关闭"),
            result = session.input.send(message) => {
                result.map_err(|_| anyhow::anyhow!("终端会话已关闭"))
            }
        }
    }

    pub(crate) fn ack(&self, id: &str, sequence: u64) -> Result<()> {
        let entry = self.session(id)?;
        entry.rendered.send_if_modified(|seen| {
            if seen.checked_add(1) == Some(sequence) {
                *seen = sequence;
                true
            } else {
                false
            }
        });
        Ok(())
    }

    pub(crate) fn close(&self, id: &str) {
        if let Some(entry) = self.attached.lock().remove(id) {
            entry.cancel.cancel();
        }
    }

    pub(crate) fn close_all(&self) {
        for (_, entry) in self.attached.lock().drain() {
            entry.cancel.cancel();
        }
    }
}

impl Drop for TerminalSessions {
    fn drop(&mut self) {
        self.close_all();
    }
}
