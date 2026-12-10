use super::*;

/// 传输历史与尚未送达对端的同步删除。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct TransferHistoryStore {
    pub(super) entries: Vec<TransferHistoryEntry>,
    #[serde(default, rename = "pending_deletion_revisions")]
    pub(super) pending_deletions: HashMap<String, Vec<TransferHistoryRevision>>,
}

impl TransferHistoryStore {
    fn commit(&mut self, data_dir: &Path, next: Self) -> anyhow::Result<()> {
        crate::fsutil::atomic_write_json(&transfer_history_path(data_dir), &next)?;
        *self = next;
        Ok(())
    }

    fn commit_entries(
        &mut self,
        data_dir: &Path,
        entries: Vec<TransferHistoryEntry>,
    ) -> anyhow::Result<()> {
        let previous = std::mem::replace(&mut self.entries, entries);
        match crate::fsutil::atomic_write_json(&transfer_history_path(data_dir), self) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.entries = previous;
                Err(error)
            }
        }
    }
}

impl NodeRuntime {
    fn history_entry(&self, record: &TransferRecord) -> TransferHistoryEntry {
        let receive = match record.progress.direction.as_deref() {
            Some("receive") => true,
            Some(_) => false,
            None => record.offer().target_node_id == self.node_id(),
        };
        let (direction, peer_node_id, peer_name) = if receive {
            (
                "receive".to_string(),
                record.offer().source_node_id.clone(),
                record
                    .peer_name
                    .clone()
                    .unwrap_or_else(|| record.offer().source_name.clone()),
            )
        } else {
            (
                "send".to_string(),
                record.offer().target_node_id.clone(),
                record
                    .peer_name
                    .clone()
                    .unwrap_or_else(|| short_node_id(&record.offer().target_node_id)),
            )
        };
        let item_root = record
            .received_location
            .as_ref()
            .filter(|(directory, _)| {
                receive && record.accepted_destination.as_ref() == Some(directory)
            })
            .map(|(_, name)| name.clone());
        TransferHistoryEntry {
            transfer_id: record.progress.transfer_id.clone(),
            direction,
            peer_node_id,
            peer_name,
            status: record.progress.status.clone(),
            completed_bytes: record.progress.completed_bytes,
            total_bytes: record.progress.total_bytes,
            completed_items: record.progress.completed_items,
            total_items: record.progress.total_items,
            source_paths: record.source_paths.clone(),
            destination: record.progress.destination.clone(),
            item_root,
            error: record.progress.error.clone(),
            retry_count: record.progress.retry_count,
            session_id: None,
            finished_at_ms: now_millis(),
        }
    }

    fn mobile_history_entry(record: &MobileTransferRecord) -> TransferHistoryEntry {
        TransferHistoryEntry {
            transfer_id: record.progress.transfer_id.clone(),
            direction: "send".to_string(),
            peer_node_id: record.session_id.clone(),
            peer_name: record.session_label.clone(),
            status: record.progress.status.clone(),
            completed_bytes: record.progress.completed_bytes,
            total_bytes: record.progress.total_bytes,
            completed_items: record.progress.completed_items,
            total_items: record.progress.total_items,
            source_paths: Vec::new(),
            destination: None,
            item_root: None,
            error: record.progress.error.clone(),
            retry_count: record.progress.retry_count,
            session_id: Some(record.session_id.clone()),
            finished_at_ms: now_millis(),
        }
    }

    fn push_transfer_history(&self, entry: TransferHistoryEntry) {
        let mut store = self.transfer_history.lock();
        let mut entries = store.entries.clone();
        entries.retain(|item| item.transfer_id != entry.transfer_id);
        entries.insert(0, entry);
        entries.truncate(TRANSFER_HISTORY_LIMIT);
        if let Err(error) = store.commit_entries(&self.data_dir, entries) {
            eprintln!("保存传输历史失败：{error}");
        }
    }

    pub(super) fn record_terminal_transfer(&self, record: &TransferRecord) {
        if is_terminal_transfer(&record.progress.status) {
            self.push_transfer_history(self.history_entry(record));
        }
    }

    /// 更新仍保留的同一代次历史，已清除的记录不重新插入。
    fn refresh_transfer_history(&self, mut entry: TransferHistoryEntry) {
        let mut store = self.transfer_history.lock();
        let Some(index) = store.entries.iter().position(|saved| {
            saved.session_id == entry.session_id
                && saved.transfer_id == entry.transfer_id
                && saved.peer_node_id == entry.peer_node_id
                && saved.retry_count == entry.retry_count
        }) else {
            return;
        };
        entry.finished_at_ms = store.entries[index].finished_at_ms;
        if store.entries[index] != entry {
            let mut entries = store.entries.clone();
            entries[index] = entry;
            if let Err(error) = store.commit_entries(&self.data_dir, entries) {
                eprintln!("更新传输历史失败：{error}");
            }
        }
    }

    pub(super) fn refresh_terminal_transfer_history(&self, record: &TransferRecord) {
        self.refresh_transfer_history(self.history_entry(record));
    }

    pub(super) fn record_terminal_mobile_transfer(&self, record: &MobileTransferRecord) {
        if is_terminal_transfer(&record.progress.status) {
            self.push_transfer_history(Self::mobile_history_entry(record));
        }
    }

    pub(super) fn refresh_terminal_mobile_transfer_history(&self, record: &MobileTransferRecord) {
        self.refresh_transfer_history(Self::mobile_history_entry(record));
    }

    pub(super) fn remove_transfer_history_entry(&self, transfer_id: &str) {
        let mut store = self.transfer_history.lock();
        if !store
            .entries
            .iter()
            .any(|entry| entry.transfer_id == transfer_id)
        {
            return;
        }
        let mut entries = store.entries.clone();
        entries.retain(|entry| entry.transfer_id != transfer_id);
        if let Err(error) = store.commit_entries(&self.data_dir, entries) {
            eprintln!("保存传输历史失败：{error}");
        }
    }

    pub fn transfer_history_snapshot(&self, session_id: Option<&str>) -> Vec<TransferHistoryEntry> {
        self.transfer_history
            .lock()
            .entries
            .iter()
            .filter(|entry| {
                session_id.is_none_or(|value| entry.session_id.as_deref() == Some(value))
            })
            .cloned()
            .collect()
    }

    /// 删除本机历史与登记待发通知使用同一份索引，重启后仍可继续投递。
    pub fn clear_transfer_history(&self, session_id: Option<&str>) -> anyhow::Result<usize> {
        let self_id = self.node_id();
        let mut store = self.transfer_history.lock();
        let mut next = store.clone();
        let mut peers = HashSet::new();
        let mut retained = Vec::new();
        for entry in next.entries {
            if session_id.is_some_and(|id| entry.session_id.as_deref() != Some(id)) {
                retained.push(entry);
                continue;
            }
            if entry.session_id.is_none() && entry.peer_node_id != self_id {
                let revision = TransferHistoryRevision {
                    transfer_id: entry.transfer_id,
                    retry_count: entry.retry_count,
                };
                let queue = next
                    .pending_deletions
                    .entry(entry.peer_node_id.clone())
                    .or_default();
                if !queue.contains(&revision) {
                    anyhow::ensure!(
                        queue.len() < MAX_HISTORY_DELETE_BATCH,
                        "对端有过多尚未确认的历史删除，请连接对端后重试"
                    );
                    queue.push(revision);
                }
                peers.insert(entry.peer_node_id);
            }
        }
        next.entries = retained;
        let cleared = store.entries.len() - next.entries.len();
        if cleared == 0 {
            return Ok(0);
        }
        store.commit(&self.data_dir, next)?;
        drop(store);
        for peer in peers {
            self.flush_history_deletions(&peer);
        }
        Ok(cleared)
    }

    /// 只删除与发送方配对的记录，网页会话记录不参与同步删除。
    pub(crate) fn forget_transfer_history_from_peer(
        &self,
        peer_id: &str,
        revisions: &[TransferHistoryRevision],
    ) -> anyhow::Result<(usize, Vec<TransferHistoryRevision>)> {
        let self_id = self.node_id();
        // 终态写入也持有 transfers 锁。可能新建同代次历史时，等待下一次删除重发。
        let transfers = self.transfers.read();
        let confirmed = revisions
            .iter()
            .filter(|revision| {
                let Some(record) = transfers.get(&revision.transfer_id) else {
                    return true;
                };
                let offer = record.offer();
                let paired = (offer.source_node_id == peer_id && offer.target_node_id == self_id)
                    || (offer.target_node_id == peer_id && offer.source_node_id == self_id);
                let progress = &record.progress;
                !paired
                    || match revision.retry_count.cmp(&progress.retry_count) {
                        std::cmp::Ordering::Less => true,
                        std::cmp::Ordering::Equal => is_terminal_transfer(&progress.status),
                        std::cmp::Ordering::Greater => {
                            !transfer::accepts_newer_attempt(&progress.status)
                        }
                    }
            })
            .cloned()
            .collect::<Vec<_>>();
        if confirmed.is_empty() {
            return Ok((0, confirmed));
        }
        let mut store = self.transfer_history.lock();
        let mut next = store.clone();
        next.entries.retain(|entry| {
            !(entry.session_id.is_none()
                && entry.peer_node_id == peer_id
                && confirmed.iter().any(|key| {
                    key.transfer_id == entry.transfer_id && key.retry_count == entry.retry_count
                }))
        });
        let removed = store.entries.len() - next.entries.len();
        if removed != 0 {
            store.commit(&self.data_dir, next)?;
        }
        Ok((removed, confirmed))
    }

    pub fn flush_history_deletions(&self, peer_id: &str) -> bool {
        let entries = self
            .transfer_history
            .lock()
            .pending_deletions
            .get(peer_id)
            .cloned();
        let Some(entries) = entries else {
            return false;
        };
        let supported = self.peers.read().get(peer_id).map(|peer| {
            peer.capabilities
                .iter()
                .any(|item| item == TRANSFER_HISTORY_CAPABILITY)
        });
        let Some(supported) = supported else {
            return false;
        };
        if supported {
            return self.send_to_peer(peer_id, WireMessage::TransferHistoryDelete { entries });
        }
        if let Err(error) = self.confirm_history_deletions(peer_id, &entries) {
            eprintln!("更新传输历史待投递记录失败：{error}");
        }
        false
    }

    pub(crate) fn confirm_history_deletions(
        &self,
        peer_id: &str,
        confirmed: &[TransferHistoryRevision],
    ) -> anyhow::Result<()> {
        let mut store = self.transfer_history.lock();
        let Some(pending) = store.pending_deletions.get(peer_id) else {
            return Ok(());
        };
        let remaining = pending
            .iter()
            .filter(|item| !confirmed.contains(item))
            .cloned()
            .collect::<Vec<_>>();
        if remaining.len() != pending.len() {
            let mut next = store.clone();
            if remaining.is_empty() {
                next.pending_deletions.remove(peer_id);
            } else {
                next.pending_deletions.insert(peer_id.to_owned(), remaining);
            }
            store.commit(&self.data_dir, next)?;
        }
        Ok(())
    }
}

pub(super) fn transfer_history_path(data_dir: &Path) -> PathBuf {
    data_dir.join(TRANSFER_HISTORY_FILE)
}

/// 历史损坏不能阻止节点启动，读取失败按空历史处理。
pub(super) fn load_transfer_history(data_dir: &Path) -> TransferHistoryStore {
    let contents = match std::fs::read(transfer_history_path(data_dir)) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return TransferHistoryStore::default()
        }
        Err(error) => {
            eprintln!("读取传输历史失败：{error}");
            return TransferHistoryStore::default();
        }
    };
    let mut store = match serde_json::from_slice::<TransferHistoryStore>(&contents) {
        Ok(store) => store,
        Err(error) => {
            eprintln!("传输历史文件损坏，已忽略：{error}");
            return TransferHistoryStore::default();
        }
    };
    store
        .entries
        .retain(|entry| is_terminal_transfer(&entry.status));
    store.entries.truncate(TRANSFER_HISTORY_LIMIT);
    store.pending_deletions.retain(|peer_id, ids| {
        if peer_id.is_empty() || peer_id.len() > 256 {
            return false;
        }
        let mut seen = HashSet::new();
        ids.retain(|entry| {
            !entry.transfer_id.trim().is_empty()
                && entry.transfer_id.len() <= 256
                && seen.insert(entry.clone())
        });
        ids.truncate(MAX_HISTORY_DELETE_BATCH);
        !ids.is_empty()
    });
    store
}
