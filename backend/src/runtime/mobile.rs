use super::*;

#[derive(Debug, Clone)]
pub struct MobileTransferRecord {
    pub session_id: String,
    pub(super) session_label: String,
    pub progress: TransferProgress,
    pub staged_directory: PathBuf,
    pub(crate) managed_sources: Option<Arc<[ManagedMobilePath]>>,
    pub staged_items: HashSet<String>,
    pub downloaded_items: HashSet<String>,
    pub retryable_downloads: HashSet<String>,
    item_indices: Arc<HashMap<String, usize>>,
    /// 创建时算好的清单序列化字节数，用于全局清单内存预算。
    pub manifest_bytes: u64,
    pub updated_at_ms: i64,
}

impl MobileTransferRecord {
    pub(crate) fn offer(&self) -> &TransferOffer {
        self.progress.offer.as_ref().expect("手机传输始终保留清单")
    }

    pub(crate) fn item(&self, id: &str) -> Option<(usize, &TransferItem)> {
        let index = *self.item_indices.get(id)?;
        Some((index, self.offer().items.get(index)?))
    }

    pub(crate) fn staged_path(&self, item: &TransferItem) -> PathBuf {
        let mut path = self.staged_directory.clone();
        path.extend(Path::new(&item.relative_path).components());
        path
    }
}

fn mobile_view(record: &MobileTransferRecord) -> MobileTransferView {
    let mut downloaded_item_ids = record.downloaded_items.iter().cloned().collect::<Vec<_>>();
    downloaded_item_ids.sort();
    let mut retryable_download_item_ids = record
        .retryable_downloads
        .iter()
        .cloned()
        .collect::<Vec<_>>();
    retryable_download_item_ids.sort();
    MobileTransferView {
        session_id: record.session_id.clone(),
        progress: record.progress.clone(),
        downloaded_item_ids,
        retryable_download_item_ids,
    }
}

impl NodeRuntime {
    fn mobile_staging_root(&self) -> PathBuf {
        self.data_dir.join("mobile-transfers")
    }

    /// 只返回暂存根目录的直接子目录。
    ///
    /// 路径保存在内存记录中，因此该检查刻意只做词法判断，
    /// 拒绝根目录本身、父级组件以及嵌套路径。
    /// 它是清理调用方执行递归删除之前的最后一道守卫。
    fn is_mobile_staging_directory(&self, directory: &Path) -> bool {
        let Ok(relative) = directory.strip_prefix(self.mobile_staging_root()) else {
            return false;
        };
        let mut components = relative.components();
        matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
    }

    pub fn create_mobile_session(&self, label: String) -> Result<MobileSession, String> {
        let now = now_millis();
        self.prune_expired_mobile_sessions_at(now);
        let mut sessions = self.mobile_sessions.write();
        if sessions.len() >= MAX_MOBILE_SESSIONS {
            return Err("手机会话数量已达到上限".to_string());
        }
        let session = MobileSession {
            session_id: Uuid::new_v4().to_string(),
            node_id: self.node_id(),
            node_name: self.node_info().node_name,
            label,
            created_at_ms: now,
            last_seen_ms: now,
        };
        sessions.insert(session.session_id.clone(), session.clone());
        Ok(session)
    }

    pub fn touch_mobile_session(&self, session_id: &str) -> Option<MobileSession> {
        let now = now_millis();
        let mut sessions = self.mobile_sessions.write();
        let session = sessions.get_mut(session_id)?;
        if now.saturating_sub(session.last_seen_ms) > MOBILE_SESSION_TTL_MS {
            sessions.remove(session_id);
            return None;
        }
        session.last_seen_ms = now;
        Some(session.clone())
    }

    pub fn prune_expired_mobile_sessions(&self) {
        self.prune_expired_mobile_sessions_at(now_millis());
    }

    fn prune_expired_mobile_sessions_at(&self, now: i64) {
        self.mobile_sessions
            .write()
            .retain(|_, session| now.saturating_sub(session.last_seen_ms) <= MOBILE_SESSION_TTL_MS);
    }

    pub fn mobile_sessions_snapshot(&self) -> Vec<MobileSession> {
        self.prune_expired_mobile_sessions();
        let sessions = self.mobile_sessions.read();
        let mut result = sessions.values().cloned().collect::<Vec<_>>();
        result.sort_by_key(|session| session.created_at_ms);
        result
    }

    pub fn create_mobile_transfer(
        &self,
        session_id: &str,
        offer: TransferOffer,
    ) -> Result<MobileTransferView, String> {
        self.register_mobile_offer(session_id, offer, None)
    }

    pub(super) fn register_mobile_offer(
        &self,
        session_id: &str,
        offer: TransferOffer,
        managed_sources: Option<Arc<[ManagedMobilePath]>>,
    ) -> Result<MobileTransferView, String> {
        let session = self
            .touch_mobile_session(session_id)
            .ok_or_else(|| "手机会话已过期".to_string())?;
        let _update_gate = self.transfer_update_gate.lock();
        if self.update_installing.load(Ordering::SeqCst) {
            return Err(UPDATE_INSTALLING_MESSAGE.to_string());
        }
        let source_bytes = managed_sources
            .iter()
            .flat_map(|v| v.iter())
            .map(|s| {
                (s.path.as_os_str().len()
                    + s.item_id.len()
                    + std::mem::size_of::<ManagedMobilePath>()) as u64
            })
            .sum::<u64>();
        let manifest_bytes = serde_json::to_vec(&offer)
            .map_err(|error| format!("无法计算手机传输清单大小：{error}"))?
            .len() as u64
            + source_bytes;
        let mut transfers = self.mobile_transfers.write();
        let used_manifest_bytes = transfers
            .values()
            .map(|record| record.manifest_bytes)
            .sum::<u64>();
        if used_manifest_bytes + manifest_bytes > MAX_MOBILE_MANIFEST_BYTES {
            return Err("手机传输清单资源暂时不足，请稍后重试".to_string());
        }
        if transfers.contains_key(&offer.transfer_id) {
            return Err("手机传输任务已存在".to_string());
        }
        if transfers.len() >= MAX_MOBILE_TRANSFER_RECORDS {
            return Err("手机传输记录资源暂时不足，请稍后重试".to_string());
        }
        let item_indices = Arc::new(manifest_item_indices(&offer));
        let progress = transfer_progress(offer.into(), "receive");
        // `transfer_id` 由对端提供，也会出现在 HTTP API 中。
        // 它只作为协议键使用，绝不作为路径组件：
        // 新生成的 UUID 给每个传输一个不透明的暂存目录，
        // 不存在路径穿越或与根目录重名的风险。
        let staged_directory = self.mobile_staging_root().join(Uuid::new_v4().to_string());
        let record = MobileTransferRecord {
            session_id: session_id.to_string(),
            session_label: if session.label.trim().is_empty() {
                "网页会话".to_string()
            } else {
                session.label
            },
            progress,
            staged_directory,
            managed_sources,
            staged_items: HashSet::new(),
            downloaded_items: HashSet::new(),
            retryable_downloads: HashSet::new(),
            item_indices,
            manifest_bytes,
            updated_at_ms: now_millis(),
        };
        let view = mobile_view(&record);
        transfers.insert(record.progress.transfer_id.clone(), record);
        Ok(view)
    }

    pub fn mobile_transfers_snapshot(&self, session_id: Option<&str>) -> Vec<MobileTransferView> {
        let mut transfers = self
            .mobile_transfers
            .read()
            .values()
            .filter(|record| session_id.is_none_or(|id| id == record.session_id))
            .map(mobile_view)
            .collect::<Vec<_>>();
        transfers.sort_unstable_by(|a, b| a.progress.transfer_id.cmp(&b.progress.transfer_id));
        transfers
    }

    pub fn touch_mobile_session_transfers(&self, session_id: &str) {
        let now = now_millis();
        let mut transfers = self.mobile_transfers.write();
        for record in transfers.values_mut() {
            if record.session_id == session_id
                && matches!(
                    record.progress.status,
                    TransferStatus::Waiting
                        | TransferStatus::Accepted
                        | TransferStatus::Uploading
                        | TransferStatus::Ready
                )
            {
                record.updated_at_ms = now;
            }
        }
    }

    pub fn touch_mobile_transfer_activity(&self, transfer_id: &str) -> bool {
        let mut transfers = self.mobile_transfers.write();
        let Some(record) = transfers.get_mut(transfer_id) else {
            return false;
        };
        let downloading = matches!(
            record.progress.status,
            TransferStatus::Accepted
                | TransferStatus::Uploading
                | TransferStatus::Ready
                | TransferStatus::Delivered
        );
        if !downloading {
            return false;
        }
        record.updated_at_ms = now_millis();
        true
    }

    pub fn prune_mobile_transfers(&self) -> Vec<PathBuf> {
        let sessions = self.mobile_sessions.read();
        let mut transfers = self.mobile_transfers.write();
        let now = now_millis();
        let mut cleanup = Vec::new();
        for record in transfers.values_mut().filter(|record| {
            sessions.contains_key(&record.session_id)
                && !is_terminal_transfer(&record.progress.status)
                && now.saturating_sub(record.updated_at_ms) > TRANSFER_ACTIVITY_TIMEOUT_MS
        }) {
            record.progress.status = TransferStatus::Failed;
            record.progress.error = Some("手机传输长时间没有进展，已自动失败".to_string());
            record.updated_at_ms = now;
            self.record_terminal_mobile_transfer(record);
            cleanup.push(record.staged_directory.clone());
        }
        let mut terminal: Vec<_> = transfers
            .iter()
            .filter(|(_, record)| is_terminal_transfer(&record.progress.status))
            .collect();
        terminal
            .sort_unstable_by_key(|(id, record)| (std::cmp::Reverse(record.updated_at_ms), *id));
        let mut counts = HashMap::<&str, (usize, usize)>::new();
        let mut failed_count = 0;
        let mut excess = HashSet::new();
        for (id, record) in terminal {
            let failed = record.progress.status == TransferStatus::Failed;
            failed_count += usize::from(failed);
            let session_excess = if sessions.contains_key(&record.session_id) {
                let (terminal_count, session_failed_count) =
                    counts.entry(&record.session_id).or_default();
                *terminal_count += 1;
                *session_failed_count += usize::from(failed);
                *terminal_count > MAX_MOBILE_TERMINAL_TRANSFERS_PER_SESSION
                    || (failed && *session_failed_count > MAX_MOBILE_FAILED_TRANSFERS_PER_SESSION)
            } else {
                false
            };
            if session_excess || (failed && failed_count > MAX_MOBILE_FAILED_TRANSFERS) {
                excess.insert(id.clone());
            }
        }
        transfers.retain(|id, record| {
            let failed = record.progress.status == TransferStatus::Failed;
            let retention = if failed {
                FAILED_TRANSFER_RETENTION_MS
            } else {
                TRANSFER_RETENTION_MS
            };
            let expired = is_terminal_transfer(&record.progress.status)
                && now.saturating_sub(record.updated_at_ms) > retention;
            let keep = !excess.contains(id)
                && !expired
                && (failed || sessions.contains_key(&record.session_id));
            if !keep {
                cleanup.push(record.staged_directory.clone());
            }
            keep
        });
        cleanup.retain(|directory| self.is_mobile_staging_directory(directory));
        cleanup.sort_unstable();
        cleanup.dedup();
        cleanup
    }

    /// 只有第一次接受时交给暂存任务；空切片继续标记这单不接受客户端上传。
    pub(crate) fn take_managed_mobile_sources(&self, id: &str) -> Option<Arc<[ManagedMobilePath]>> {
        let mut records = self.mobile_transfers.write();
        let record = records.get_mut(id)?;
        if record.progress.status != TransferStatus::Accepted {
            return None;
        }
        let sources = record.managed_sources.as_mut()?;
        (!sources.is_empty()).then(|| std::mem::take(sources))
    }

    #[cfg(test)]
    pub fn mobile_transfer(&self, transfer_id: &str) -> Option<MobileTransferRecord> {
        self.mobile_transfers.read().get(transfer_id).cloned()
    }

    #[cfg(test)]
    pub(crate) fn mobile_transfer_view(&self, transfer_id: &str) -> Option<MobileTransferView> {
        self.mobile_transfers
            .read()
            .get(transfer_id)
            .map(mobile_view)
    }

    /// 删除失败的移动端传输记录，并释放其清单预算。
    pub fn remove_failed_mobile_transfer(&self, transfer_id: &str) -> Option<MobileTransferRecord> {
        let mut transfers = self.mobile_transfers.write();
        if transfers.get(transfer_id)?.progress.status != TransferStatus::Failed {
            return None;
        }
        transfers.remove(transfer_id)
    }

    pub fn set_mobile_transfer_status(
        &self,
        transfer_id: &str,
        session_id: &str,
        status: TransferStatus,
    ) -> Option<(MobileTransferView, Option<PathBuf>)> {
        let mut transfers = self.mobile_transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if record.session_id != session_id {
            return None;
        }
        let current = &record.progress.status;
        let reason = match status {
            TransferStatus::Accepted if *current == TransferStatus::Waiting => None,
            TransferStatus::Rejected if *current == TransferStatus::Waiting => {
                Some("手机端拒绝了传输")
            }
            TransferStatus::Cancelled if is_active_transfer(current) => Some("手机传输已取消"),
            _ => return Some((mobile_view(record), None)),
        };
        record.progress.status = status;
        record.updated_at_ms = now_millis();
        record.progress.error = reason.map(str::to_string);
        let view = mobile_view(record);
        let cleanup = reason.map(|_| {
            self.record_terminal_mobile_transfer(record);
            record.staged_directory.clone()
        });
        Some((view, cleanup))
    }

    pub fn stage_mobile_item(
        &self,
        transfer_id: &str,
        index: usize,
        item_id: &str,
        bytes: u64,
        digest: String,
    ) -> Option<()> {
        let mut transfers = self.mobile_transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if !matches!(
            record.progress.status,
            TransferStatus::Accepted | TransferStatus::Uploading
        ) {
            return None;
        }
        let offer = record.progress.offer.as_mut()?;
        let item = offer.items.get(index)?;
        if item.item_id != item_id || item.size != bytes {
            return None;
        }
        if item.sha256 != digest {
            Arc::make_mut(offer).items[index].sha256 = digest;
        }
        if record.staged_items.insert(item_id.to_string()) {
            record.progress.completed_items = record.progress.completed_items.saturating_add(1);
            record.progress.completed_bytes = record.progress.completed_bytes.saturating_add(bytes);
        }
        record.updated_at_ms = now_millis();
        record.progress.status = if record.progress.completed_items >= record.progress.total_items {
            TransferStatus::Ready
        } else {
            TransferStatus::Uploading
        };
        Some(())
    }

    pub fn begin_mobile_upload(&self, transfer_id: &str) -> Option<()> {
        let mut transfers = self.mobile_transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if !matches!(
            record.progress.status,
            TransferStatus::Accepted | TransferStatus::Uploading
        ) {
            return None;
        }
        record.progress.status = TransferStatus::Uploading;
        record.updated_at_ms = now_millis();
        Some(())
    }

    pub fn mark_mobile_item_downloaded(
        &self,
        transfer_id: &str,
        item_id: &str,
        provided_only: bool,
    ) -> Option<()> {
        let mut transfers = self.mobile_transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if !matches!(
            record.progress.status,
            TransferStatus::Ready | TransferStatus::Delivered | TransferStatus::Completed
        ) || !record.staged_items.contains(item_id)
        {
            return None;
        }
        if provided_only {
            if !record.downloaded_items.contains(item_id) {
                record.retryable_downloads.insert(item_id.to_string());
            }
        } else {
            record.downloaded_items.insert(item_id.to_string());
            record.retryable_downloads.remove(item_id);
        }
        record.updated_at_ms = now_millis();
        let status = if record.downloaded_items.len() == record.progress.total_items {
            TransferStatus::Completed
        } else if record.downloaded_items.len() + record.retryable_downloads.len()
            == record.progress.total_items
        {
            TransferStatus::Delivered
        } else {
            TransferStatus::Ready
        };
        if record.progress.status != status {
            let was_delivered =
                std::mem::replace(&mut record.progress.status, status) == TransferStatus::Delivered;
            // 下载提供与保存确认可能并发，历史写入与状态转换在同一锁内排序。
            if was_delivered {
                self.refresh_terminal_mobile_transfer_history(record);
            } else {
                self.record_terminal_mobile_transfer(record);
            }
        }
        Some(())
    }

    pub fn fail_mobile_transfer(
        &self,
        transfer_id: &str,
        message: String,
    ) -> Option<(MobileTransferView, Option<PathBuf>)> {
        let mut transfers = self.mobile_transfers.write();
        let record = transfers.get_mut(transfer_id)?;
        if record.progress.status.accepts_upload()
            || record.progress.status == TransferStatus::Waiting
        {
            record.progress.status = TransferStatus::Failed;
            record.progress.error = Some(message);
            record.updated_at_ms = now_millis();
            self.record_terminal_mobile_transfer(record);
        }
        let cleanup = (record.progress.status == TransferStatus::Failed)
            .then(|| record.staged_directory.clone());
        Some((mobile_view(record), cleanup))
    }

    #[cfg(test)]
    pub fn mobile_item_path(&self, transfer_id: &str, item_id: &str) -> Option<PathBuf> {
        let transfers = self.mobile_transfers.read();
        let record = transfers.get(transfer_id)?;
        if !record.staged_items.contains(item_id) {
            return None;
        }
        let (_, item) = record.item(item_id)?;
        Some(record.staged_path(item))
    }
}
