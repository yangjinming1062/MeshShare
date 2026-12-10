use super::*;

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub struct TransferRecord {
    pub progress: TransferProgress,
    pub accepted_destination: Option<Arc<PathBuf>>,
    /// 本机已提交的条目保存当时的接收根目录，发送侧确认项只有 ID。
    pub received_items: HashMap<String, Option<Arc<PathBuf>>>,
    /// 记录首个已提交项目的目录和顶层名称，定位时须与当前接收目录相符。
    pub(super) received_location: Option<(Arc<PathBuf>, String)>,
    /// 创建时快照的对端显示名。对端随后离线时历史仍能显示设备名。
    pub peer_name: Option<String>,
    /// 发送方向用户选择的根路径；接收与暂存发送为空。
    pub source_paths: Vec<String>,
    /// 已提交条目的累计字节；进度展示在此基础上叠加当前条目的在途字节。
    pub committed_bytes: u64,
    item_indices: HashMap<String, usize>,
    pub updated_at_ms: i64,
}

impl TransferRecord {
    pub(super) fn new(
        progress: TransferProgress,
        accepted_destination: Option<PathBuf>,
        peer_name: Option<String>,
    ) -> Self {
        let offer = progress.offer.as_ref().expect("节点传输需要清单");
        let item_indices = manifest_item_indices(offer);
        Self {
            progress,
            accepted_destination: accepted_destination.map(Arc::new),
            peer_name,
            item_indices,
            received_items: HashMap::new(),
            received_location: None,
            source_paths: Vec::new(),
            committed_bytes: 0,
            updated_at_ms: now_millis(),
        }
    }

    pub fn item(&self, id: &str) -> Option<&TransferItem> {
        self.offer().items.get(*self.item_indices.get(id)?)
    }

    pub fn offer(&self) -> &TransferOffer {
        self.progress
            .offer
            .as_deref()
            .expect("已登记的传输始终保留清单")
    }
}

impl NodeRuntime {
    #[cfg(test)]
    pub fn add_transfer(&self, offer: impl Into<Arc<TransferOffer>>) -> bool {
        matches!(self.receive_offer(offer.into()), Ok((_, true)))
    }

    pub(crate) fn receive_offer(
        &self,
        offer: Arc<TransferOffer>,
    ) -> Result<(TransferProgress, bool), OfferError> {
        let _gate = self.transfer_update_gate.lock();
        if let Some(record) = self.transfers.read().get(&offer.transfer_id) {
            if record.progress.direction.as_deref() == Some("receive")
                && record.offer().same_manifest(&offer)
            {
                return Ok((record.progress.clone(), false));
            }
            return Err(OfferError::Conflict);
        }
        if self.transfer_id_reserved(&offer.transfer_id) {
            return Err(OfferError::Conflict);
        }
        if self.update_installing.load(Ordering::SeqCst) {
            return Err(OfferError::Installing);
        }
        let mut progress = transfer_progress(offer.clone(), "receive");
        let accepted_destination = self.default_receive_directory();
        if let Some(destination) = accepted_destination.as_ref() {
            progress.destination = Some(crate::fsutil::display_absolute_path(destination));
            progress.status = TransferStatus::Accepted;
        }
        let mut transfers = self.transfers.write();
        let was_full = transfers.len() >= MAX_TRANSFER_RECORDS;
        if !evict_terminal_transfer_if_needed(&mut transfers) {
            return Err(OfferError::Full);
        }
        if was_full {
            self.outgoing_changed.notify_one();
        }
        transfers.insert(
            offer.transfer_id.clone(),
            TransferRecord::new(
                progress.clone(),
                accepted_destination,
                Some(offer.source_name.clone()),
            ),
        );
        drop(transfers);
        self.publish_event(WireMessage::TransferProgress {
            progress: progress.clone(),
        });
        Ok((progress, true))
    }

    /// WebSocket 与 HTTP 确认在同一把锁内对照当前代次、状态和清单，避免晚到的消息重新打开终态。
    pub(crate) fn apply_peer_progress(
        &self,
        peer: &str,
        mut next: TransferProgress,
        acknowledged_item: Option<&str>,
    ) -> bool {
        let _gate = self.transfer_update_gate.lock();
        if is_active_transfer(&next.status) && self.update_installing.load(Ordering::SeqCst) {
            return false;
        }
        let mut transfers = self.transfers.write();
        let Some(record) = transfers.get_mut(&next.transfer_id) else {
            return false;
        };
        if record.progress.direction.as_deref() != Some("send")
            || record.offer().target_node_id != peer
            || !valid_progress_transition(&record.progress, &next)
        {
            return false;
        }
        if let Some(id) = acknowledged_item {
            if record.item(id).is_none()
                || !matches!(
                    next.status,
                    TransferStatus::Uploading | TransferStatus::Completed
                )
                || next.completed_items == 0
                || next.retry_count != record.progress.retry_count
            {
                return false;
            }
            record.received_items.insert(id.to_string(), None);
            record.committed_bytes = record.committed_bytes.max(next.completed_bytes);
        }
        let was_terminal = is_terminal_transfer(&record.progress.status);
        let same_attempt = record.progress.retry_count == next.retry_count;
        let changed = !same_attempt || record.progress.status != next.status;
        next.offer = record.progress.offer.take();
        next.direction = record.progress.direction.clone();
        next.awaiting_offer_reply = false;
        record.progress = next;
        record.updated_at_ms = now_millis();
        match (was_terminal, is_terminal_transfer(&record.progress.status)) {
            (true, true) if same_attempt => self.refresh_terminal_transfer_history(record),
            (_, true) => self.record_terminal_transfer(record),
            (true, false) => self.remove_transfer_history_entry(&record.progress.transfer_id),
            _ => {}
        }
        if changed {
            self.outgoing_changed.notify_one();
        }
        self.publish_event(WireMessage::TransferProgress {
            progress: record.progress.clone(),
        });
        true
    }

    #[cfg(test)]
    pub fn transfer(&self, transfer_id: &str) -> Option<TransferRecord> {
        self.transfers.read().get(transfer_id).cloned()
    }

    pub fn set_transfer_acceptance(
        &self,
        transfer_id: &str,
        destination: PathBuf,
    ) -> Option<TransferProgress> {
        let mut transfers = self.transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if !matches!(record.progress.status, TransferStatus::Waiting) {
            return None;
        }
        record.updated_at_ms = now_millis();
        record.progress.destination = Some(crate::fsutil::display_absolute_path(&destination));
        record.accepted_destination = Some(Arc::new(destination));
        record.progress.status = TransferStatus::Accepted;
        Some(record.progress.clone())
    }

    /// digest 是已提交文件内容的摘要，回填到清单后下载校验以它为准。
    pub fn mark_item_received(
        &self,
        transfer_id: &str,
        item_id: &str,
        bytes: u64,
        digest: String,
        generation: u32,
    ) -> Option<TransferProgress> {
        let mut transfers = self.transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if record.progress.retry_count != generation || !record.progress.status.accepts_upload() {
            return None;
        }
        let index = *record.item_indices.get(item_id)?;
        let offer = record.progress.offer.as_mut()?;
        let item = &offer.items[index];
        if item.size != bytes {
            return None;
        }
        if item.sha256 != digest {
            Arc::make_mut(offer).items[index].sha256 = digest;
        }
        let item = &offer.items[index];
        let directory = record.accepted_destination.clone()?;
        if let std::collections::hash_map::Entry::Vacant(entry) =
            record.received_items.entry(item_id.to_owned())
        {
            entry.insert(Some(directory.clone()));
            record.committed_bytes = record.committed_bytes.saturating_add(bytes);
            record.progress.completed_items = record.progress.completed_items.saturating_add(1);
            let saved_directory = record
                .received_location
                .as_ref()
                .map(|(directory, _)| directory);
            if Some(&directory) != saved_directory {
                if let Some(Component::Normal(name)) =
                    Path::new(&item.relative_path).components().next()
                {
                    record.received_location =
                        Some((directory, name.to_string_lossy().into_owned()));
                }
            }
        }

        record.updated_at_ms = now_millis();
        if record.progress.completed_items >= record.progress.total_items {
            record.progress.status = TransferStatus::Completed;
        } else {
            record.progress.status = TransferStatus::Uploading;
        }
        record.progress.completed_bytes = record
            .progress
            .completed_bytes
            .max(record.committed_bytes.min(record.progress.total_bytes));
        if record.progress.status == TransferStatus::Completed {
            self.record_terminal_transfer(record);
        }
        Some(record.progress.clone())
    }

    /// 已落盘文件校验通过后，重复 PUT 也表示本代上传已经开始。
    pub(crate) fn confirm_received_item(
        &self,
        transfer_id: &str,
        item_id: &str,
        generation: u32,
    ) -> Option<TransferProgress> {
        let mut transfers = self.transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if record.progress.retry_count != generation || !record.received_items.contains_key(item_id)
        {
            return None;
        }
        match record.progress.status {
            TransferStatus::Accepted => record.progress.status = TransferStatus::Uploading,
            TransferStatus::Uploading | TransferStatus::Completed => {}
            _ => return None,
        }
        record.updated_at_ms = now_millis();
        Some(record.progress.clone())
    }

    #[cfg(test)]
    pub fn fail_transfer(
        &self,
        transfer_id: &str,
        message: String,
        status: TransferStatus,
    ) -> Option<TransferProgress> {
        self.fail_transfer_at_generation(transfer_id, message, status, None)
    }

    pub(crate) fn fail_transfer_at_generation(
        &self,
        transfer_id: &str,
        message: String,
        status: TransferStatus,
        expected: Option<u32>,
    ) -> Option<TransferProgress> {
        let mut transfers = self.transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if expected.is_some_and(|generation| generation != record.progress.retry_count) {
            return None;
        }
        if matches!(
            record.progress.status,
            TransferStatus::Completed
                | TransferStatus::Ready
                | TransferStatus::Delivered
                | TransferStatus::Rejected
                | TransferStatus::Failed
                | TransferStatus::Cancelled
        ) {
            return Some(record.progress.clone());
        }
        Some(self.finish_transfer_record(record, message, status))
    }

    pub(super) fn finish_transfer_record(
        &self,
        record: &mut TransferRecord,
        message: String,
        status: TransferStatus,
    ) -> TransferProgress {
        record.progress.status = status;
        record.progress.awaiting_offer_reply = false;
        record.progress.error = Some(message);

        record.updated_at_ms = now_millis();
        self.record_terminal_transfer(record);
        self.notify_outgoing_sender(record);
        record.progress.clone()
    }

    pub fn retry_transfer(
        &self,
        transfer_id: &str,
        status: TransferStatus,
    ) -> Result<TransferProgress, TransferRetryError> {
        if !matches!(status, TransferStatus::Waiting | TransferStatus::Accepted) {
            return Err(TransferRetryError::NotRetryable);
        }
        let _update_gate = self.transfer_update_gate.lock();
        if self.update_installing.load(Ordering::SeqCst) {
            return Err(TransferRetryError::InstallingUpdate);
        }
        let mut transfers = self.transfers.write();
        let record = transfers
            .get_mut(transfer_id)
            .ok_or(TransferRetryError::NotRetryable)?;
        if record.progress.status != TransferStatus::Failed {
            return Err(TransferRetryError::NotRetryable);
        }
        let retry_count = record
            .progress
            .retry_count
            .checked_add(1)
            .ok_or(TransferRetryError::NotRetryable)?;
        if status == TransferStatus::Waiting {
            record.accepted_destination = None;
            record.progress.destination = None;
        }
        record.progress.retry_count = retry_count;
        record.progress.status = status;
        record.progress.awaiting_offer_reply = false;
        record.progress.error = None;

        record.updated_at_ms = now_millis();
        self.remove_transfer_history_entry(transfer_id);
        self.notify_outgoing_sender(record);
        Ok(record.progress.clone())
    }

    /// 删除失败的传输记录。未失败的记录会保留并拒绝删除，
    /// 使活动任务不会被直接丢弃而不先取消。
    pub fn remove_failed_transfer(&self, transfer_id: &str) -> Option<TransferProgress> {
        let mut transfers = self.transfers.write();
        if transfers.get(transfer_id)?.progress.status != TransferStatus::Failed {
            return None;
        }
        let record = transfers.remove(transfer_id)?;
        self.notify_outgoing_sender(&record);
        Some(record.progress)
    }

    #[cfg(test)]
    pub fn set_transfer_source_paths(&self, transfer_id: &str, paths: Vec<String>) {
        if let Some(record) = self.transfers.write().get_mut(transfer_id) {
            record.source_paths = paths;
        }
    }
}

impl NodeRuntime {
    pub fn transfers_snapshot(&self) -> Vec<TransferProgress> {
        self.prune_transfers();
        let mut transfers = self
            .transfers
            .read()
            .values()
            .map(|record| record.progress.clone())
            .collect::<Vec<_>>();
        transfers.sort_unstable_by(|a, b| a.transfer_id.cmp(&b.transfer_id));
        transfers
    }

    pub(crate) fn receiver_reconciliation(&self, peer_id: &str) -> Vec<TransferProgress> {
        self.transfers
            .read()
            .values()
            .filter(|record| {
                record.progress.direction.as_deref() == Some("receive")
                    && record.offer().source_node_id == peer_id
            })
            .map(|record| record.progress.clone().without_offer())
            .collect()
    }

    pub fn prune_transfers(&self) {
        let now = now_millis();
        let mut transfers = self.transfers.write();
        let previous_count = transfers.len();
        let mut stale = Vec::new();
        for record in transfers.values_mut() {
            if is_terminal_transfer(&record.progress.status) {
                continue;
            }
            // 已接受却没有开始上传说明发送端没有接上，用更短的窗口暴露问题。
            let accepted = record.progress.status == TransferStatus::Accepted;
            let idle_timeout = if accepted {
                TRANSFER_ACCEPTED_IDLE_TIMEOUT_MS
            } else {
                TRANSFER_ACTIVITY_TIMEOUT_MS
            };
            if now.saturating_sub(record.updated_at_ms) > idle_timeout {
                record.progress.status = TransferStatus::Failed;
                record.progress.awaiting_offer_reply = false;
                record.progress.error = Some(
                    if accepted {
                        "接收端已确认，但发送端没有开始上传，已自动失败"
                    } else {
                        "传输长时间没有进展，已自动失败"
                    }
                    .to_string(),
                );
                record.updated_at_ms = now;
                self.record_terminal_transfer(record);
                self.notify_outgoing_sender(record);
                stale.push((
                    record.progress.clone(),
                    record.offer().source_node_id.clone(),
                    record.offer().target_node_id.clone(),
                ));
            }
        }
        transfers.retain(|_, record| {
            !is_terminal_transfer(&record.progress.status)
                || now.saturating_sub(record.updated_at_ms)
                    <= if record.progress.status == TransferStatus::Failed {
                        FAILED_TRANSFER_RETENTION_MS
                    } else {
                        TRANSFER_RETENTION_MS
                    }
        });
        let mut terminal_ids = transfers
            .iter()
            .filter(|(_, record)| is_terminal_transfer(&record.progress.status))
            .map(|(id, record)| (id.clone(), record.updated_at_ms))
            .collect::<Vec<_>>();
        terminal_ids.sort_by_key(|(_, created_at)| *created_at);
        let remove_count = terminal_ids.len().saturating_sub(MAX_TERMINAL_TRANSFERS);
        for (transfer_id, _) in terminal_ids.into_iter().take(remove_count) {
            transfers.remove(&transfer_id);
        }
        let mut failed_ids = transfers
            .iter()
            .filter(|(_, record)| record.progress.status == TransferStatus::Failed)
            .map(|(id, record)| (id.clone(), record.updated_at_ms))
            .collect::<Vec<_>>();
        failed_ids.sort_by_key(|(_, updated_at)| *updated_at);
        let failed_remove_count = failed_ids.len().saturating_sub(MAX_FAILED_TRANSFERS);
        for (transfer_id, _) in failed_ids.into_iter().take(failed_remove_count) {
            transfers.remove(&transfer_id);
        }
        if transfers.len() != previous_count {
            self.outgoing_changed.notify_one();
        }
        drop(transfers);
        for (progress, source, target) in stale {
            let peer = if target == self.node_id() {
                source
            } else {
                target
            };
            if peer != self.node_id() {
                let _ = self.send_to_peer(
                    &peer,
                    WireMessage::TransferAction {
                        transfer_id: progress.transfer_id.clone(),
                        action: crate::model::TransferAction::Fail,
                        reason: progress.error.clone(),
                        retry_count: progress.retry_count,
                    },
                );
            }
            self.publish_event(WireMessage::TransferProgress { progress });
        }
    }

    pub fn transfer_source_id(&self, transfer_id: &str) -> Option<String> {
        self.transfers
            .read()
            .get(transfer_id)
            .map(|record| record.offer().source_node_id.clone())
    }

    pub fn transfer_peer_ids(&self, transfer_id: &str) -> Option<(String, String)> {
        self.transfers.read().get(transfer_id).map(|record| {
            (
                record.offer().source_node_id.clone(),
                record.offer().target_node_id.clone(),
            )
        })
    }

    pub fn mark_transfer_accepted(
        &self,
        transfer_id: &str,
        generation: u32,
    ) -> Option<TransferProgress> {
        let mut transfers = self.transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if generation != record.progress.retry_count {
            return None;
        }
        if !matches!(record.progress.status, TransferStatus::Waiting) {
            return Some(record.progress.clone());
        }
        record.progress.status = TransferStatus::Accepted;
        record.progress.awaiting_offer_reply = false;
        record.updated_at_ms = now_millis();
        self.notify_outgoing_sender(record);
        Some(record.progress.clone())
    }

    fn notify_outgoing_sender(&self, record: &TransferRecord) {
        if record.progress.direction.as_deref() == Some("send") {
            self.outgoing_changed.notify_one();
        }
    }

    /// 新建任务前，在接管锁内核对尚未进入传输表的准备任务及仍在收尾的上传。
    pub(super) fn transfer_id_reserved(&self, id: &str) -> bool {
        self.outgoing_prepares.lock().contains_key(id)
            || self.staged_outgoing.lock().contains_key(id)
            || self.outgoing_uploads.lock().contains(id)
            || self
                .transfer_locks
                .lock()
                .iter()
                .any(|(transfer, _)| transfer == id)
    }

    pub fn try_lock_transfer_item(&self, transfer_id: &str, item_id: &str) -> bool {
        self.transfer_locks
            .lock()
            .insert((transfer_id.to_string(), item_id.to_string()))
    }

    pub fn unlock_transfer_item(&self, transfer_id: &str, item_id: &str) {
        self.transfer_locks
            .lock()
            .remove(&(transfer_id.to_string(), item_id.to_string()));
    }

    pub fn register_desktop_temp_file(&self, path: &Path) -> anyhow::Result<()> {
        if !is_desktop_temp_file_path(path) {
            return Err(anyhow::anyhow!("桌面临时文件路径无效"));
        }
        let mut files = self.desktop_temp_files.lock();
        anyhow::ensure!(!files.contains(path), "桌面临时文件已登记");
        anyhow::ensure!(
            files.len() < MAX_DESKTOP_TEMP_FILES,
            "桌面临时文件登记数量已达到上限"
        );
        crate::fsutil::atomic_write_private(
            &desktop_temp_marker(&self.data_dir, path),
            &serde_json::to_vec(path)?,
        )?;
        files.insert(path.to_path_buf());
        Ok(())
    }

    pub fn unregister_desktop_temp_file(&self, path: &Path) {
        let mut files = self.desktop_temp_files.lock();
        if files.contains(path) {
            match crate::fsutil::remove_file_if_exists(&desktop_temp_marker(&self.data_dir, path)) {
                Ok(()) => {
                    files.remove(path);
                }
                Err(error) => eprintln!("清理桌面临时文件登记失败：{error}"),
            }
        }
    }

    pub fn transfer_upload_active(&self, transfer_id: &str, generation: u32) -> bool {
        self.transfers
            .read()
            .get(transfer_id)
            .is_some_and(|record| {
                record.progress.retry_count == generation && record.progress.status.accepts_upload()
            })
    }

    pub fn begin_transfer_upload(
        &self,
        transfer_id: &str,
        expected: Option<u32>,
    ) -> Option<TransferProgress> {
        let mut transfers = self.transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if expected.is_some_and(|n| n != record.progress.retry_count)
            || !record.progress.status.accepts_upload()
        {
            return None;
        }
        record.progress.status = TransferStatus::Uploading;
        record.updated_at_ms = now_millis();
        Some(record.progress.clone())
    }

    /// 在条目提交前记录当前已接收字节并生成对外进度。
    ///
    /// `completed_bytes` 取已提交字节与在途字节的高水位，保证进度只增不减
    /// 且不超过总量；`completed_items` 仍只统计已提交条目。
    pub fn report_transfer_progress(
        &self,
        transfer_id: &str,
        item_id: &str,
        received_bytes: u64,
        generation: u32,
    ) -> Option<TransferProgress> {
        let mut transfers = self.transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if record.progress.retry_count != generation
            || !record.progress.status.accepts_upload()
            || record.received_items.contains_key(item_id)
        {
            return None;
        }
        let received = received_bytes.min(record.item(item_id)?.size);
        let displayed = record
            .committed_bytes
            .saturating_add(received)
            .min(record.progress.total_bytes);
        record.progress.completed_bytes = record.progress.completed_bytes.max(displayed);
        record.updated_at_ms = now_millis();
        Some(TransferProgress {
            offer: None,
            ..record.progress.clone()
        })
    }
}

fn valid_progress_transition(current: &TransferProgress, next: &TransferProgress) -> bool {
    use TransferStatus::*;
    if next.total_bytes != current.total_bytes
        || next.total_items != current.total_items
        || next.completed_bytes > current.total_bytes
        || !(current.completed_items..=current.total_items).contains(&next.completed_items)
        || (matches!(next.status, Completed | Ready)
            && (next.completed_bytes != next.total_bytes
                || next.completed_items != next.total_items))
        || next
            .error
            .as_ref()
            .is_some_and(|error| error.len() > crate::model::MAX_WIRE_ERROR_LENGTH)
        || next
            .destination
            .as_ref()
            .is_some_and(|path| path.len() > 4096)
        || next
            .direction
            .as_deref()
            .is_some_and(|direction| !matches!(direction, "send" | "receive"))
    {
        return false;
    }
    if next.retry_count < current.retry_count || next.status == Delivered {
        return false;
    }
    if next.retry_count > current.retry_count {
        // 接收节点是代次的所有者。一次断线可能漏掉多次重试。
        return accepts_newer_attempt(&current.status);
    }
    match current.status {
        Waiting => true,
        Accepted => next.status != Waiting,
        Uploading => matches!(
            next.status,
            Uploading | Completed | Ready | Failed | Cancelled
        ),
        Ready => matches!(next.status, Ready | Completed | Cancelled),
        Failed => matches!(next.status, Failed | Completed | Rejected | Cancelled),
        Rejected | Cancelled | Completed | Delivered => next.status == current.status,
    }
}

pub(super) fn accepts_newer_attempt(status: &TransferStatus) -> bool {
    is_active_transfer(status) || *status == TransferStatus::Failed
}

pub(super) fn evict_terminal_transfer_if_needed(
    transfers: &mut HashMap<String, TransferRecord>,
) -> bool {
    if transfers.len() < MAX_TRANSFER_RECORDS {
        return true;
    }
    let terminal_id = transfers
        .iter()
        .filter(|(_, record)| {
            matches!(
                record.progress.status,
                TransferStatus::Completed
                    | TransferStatus::Rejected
                    | TransferStatus::Failed
                    | TransferStatus::Cancelled
            )
        })
        .min_by_key(|(_, record)| record.updated_at_ms)
        .map(|(transfer_id, _)| transfer_id.clone());
    if let Some(transfer_id) = terminal_id {
        transfers.remove(&transfer_id);
        true
    } else {
        false
    }
}
