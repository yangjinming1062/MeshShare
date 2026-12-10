use super::*;
use anyhow::Context;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const CLIPBOARD_THUMBNAIL_WIDTH: u32 = 96;
const CLIPBOARD_THUMBNAIL_HEIGHT: u32 = 72;

fn clipboard_clock_key(clock: &crate::model::Hlc) -> String {
    format!("{}:{}:{}", clock.physical_ms, clock.logical, clock.node_id)
}

pub(super) fn clipboard_payload_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(CLIPBOARD_PAYLOAD_DIR)
}

/// 缩略图与图片载荷同目录，文件名由图片名派生，索引里不另存路径。
pub(super) fn clipboard_thumbnail_name(image_path: &str) -> String {
    let stem = Path::new(image_path)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(image_path);
    format!("{stem}.thumb.png")
}

pub(super) fn is_clipboard_index_temp_name(name: &str, base: &str) -> bool {
    name.strip_prefix(base)
        .is_some_and(|suffix| suffix.starts_with(".tmp-"))
}

pub(super) fn remove_clipboard_temp_file(path: &Path) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !(metadata.is_file() || metadata.file_type().is_symlink()) {
        return;
    }
    if let Err(error) = std::fs::remove_file(path) {
        eprintln!("清理剪贴板临时文件失败 {}：{error}", path.display());
    }
}

pub(super) fn cleanup_clipboard_temp_files(data_dir: &Path) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(data_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if is_clipboard_index_temp_name(name, CLIPBOARD_HISTORY_FILE)
            || is_clipboard_index_temp_name(name, CLIPBOARD_CURRENT_FILE)
        {
            remove_clipboard_temp_file(&entry.path());
        }
    }
    Ok(())
}

pub(super) fn safe_clipboard_payload_name(name: &str, extension: &str) -> bool {
    let path = Path::new(name);
    path.components().count() == 1
        && path.file_name().and_then(|value| value.to_str()) == Some(name)
        && path.extension().and_then(|value| value.to_str()) == Some(extension)
        && name.len() <= 128
}

fn clipboard_history_record_valid(
    directory: &Path,
    record: &ClipboardHistoryRecord,
) -> std::io::Result<bool> {
    if record.event_id.is_empty()
        || record.event_id.len() > 256
        || record.source_node_id.is_empty()
        || record.source_node_id.len() > 256
        || record.source_name.len() > 256
        || record.content_hash.len() != 64
        || (record.text_path.is_none() && record.text_len != 0)
        || (record.image_path.is_none() && record.image_len != 0)
        || (record.text_path.is_none() && record.image_path.is_none())
    {
        return Ok(false);
    }
    for (name, extension, size, limit) in [
        (
            &record.text_path,
            "txt",
            record.text_len,
            CLIPBOARD_TEXT_LIMIT,
        ),
        (
            &record.image_path,
            "png",
            record.image_len,
            CLIPBOARD_IMAGE_LIMIT,
        ),
    ] {
        let Some(name) = name else { continue };
        if size > limit || !safe_clipboard_payload_name(name, extension) {
            return Ok(false);
        }
        let path = directory.join(name);
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if !metadata.is_file() || metadata.len() != size as u64 {
            return Ok(false);
        }
        if extension == "png" && !crate::clipboard::is_valid_png(&std::fs::read(path)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn restore_clipboard_history_index(
    data_dir: &Path,
    config: &PersistedConfig,
) -> anyhow::Result<Vec<Arc<ClipboardHistoryRecord>>> {
    let records: Vec<Arc<ClipboardHistoryRecord>> =
        match std::fs::read(data_dir.join(CLIPBOARD_HISTORY_FILE)) {
            Ok(contents) => serde_json::from_slice(&contents).context("无法解析剪贴板历史索引")?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error).context("无法读取剪贴板历史索引"),
        };
    let directory = clipboard_payload_dir(data_dir);
    if records.is_empty() {
        std::fs::create_dir_all(&directory)?;
    }
    anyhow::ensure!(
        std::fs::symlink_metadata(&directory)
            .context("无法访问剪贴板历史目录")?
            .is_dir(),
        "剪贴板历史载荷需要独立目录"
    );
    let entries = std::fs::read_dir(&directory).context("无法读取剪贴板历史目录")?;
    let mut history = Vec::new();
    for record in records.into_iter().take(MAX_CLIPBOARD_HISTORY_COUNT) {
        if clipboard_history_record_valid(&directory, &record).context("无法读取剪贴板历史文件")?
        {
            history.push(record);
        }
    }
    prune_clipboard_history_records(&mut history, config, now_millis());
    let referenced: HashSet<_> = history.iter().flat_map(|r| r.payload_names()).collect();
    let mut unreferenced = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| !referenced.contains(name))
        {
            unreferenced.push(entry.path());
        }
    }
    // 完整读取索引和目录后才提交，避免将暂时无法读取的载荷当作孤立文件。
    persist_clipboard_history(data_dir, &history)?;
    for path in unreferenced {
        remove_clipboard_temp_file(&path);
    }
    Ok(history)
}

fn persist_clipboard_history(
    data_dir: &Path,
    history: &[Arc<ClipboardHistoryRecord>],
) -> anyhow::Result<()> {
    crate::fsutil::atomic_write_json(&data_dir.join(CLIPBOARD_HISTORY_FILE), history)
}

pub(super) fn persist_clipboard_current(
    data_dir: &Path,
    snapshot: &ClipboardSnapshot,
) -> anyhow::Result<()> {
    crate::fsutil::atomic_write_json(&data_dir.join(CLIPBOARD_CURRENT_FILE), snapshot)
}

pub(super) fn load_clipboard_current(data_dir: &Path) -> Option<ClipboardSnapshot> {
    let snapshot = (|| -> anyhow::Result<Option<ClipboardSnapshot>> {
        let contents = match std::fs::read(data_dir.join(CLIPBOARD_CURRENT_FILE)) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let snapshot = serde_json::from_slice(&contents)?;
        validated_clipboard_image(&snapshot)?;
        Ok(Some(snapshot))
    })();
    snapshot.unwrap_or_else(|error| {
        eprintln!("读取当前剪贴板失败，尝试读取历史：{error:#}");
        None
    })
}

pub(super) fn write_clipboard_payload(
    data_dir: &Path,
    storage_id: &str,
    extension: &str,
    bytes: &[u8],
) -> anyhow::Result<String> {
    let directory = clipboard_payload_dir(data_dir);
    std::fs::create_dir_all(&directory)?;
    let name = format!("{storage_id}.{extension}");
    crate::fsutil::atomic_write(&directory.join(&name), bytes)?;
    Ok(name)
}

pub(super) fn write_clipboard_history_record(
    data_dir: &Path,
    snapshot: &ClipboardSnapshot,
    image: Option<&[u8]>,
    recorded_at_ms: i64,
    content_hash: String,
) -> anyhow::Result<ClipboardHistoryRecord> {
    let storage_id = Uuid::new_v4().to_string();
    let text_path = snapshot
        .text
        .as_ref()
        .map(|text| write_clipboard_payload(data_dir, &storage_id, "txt", text.as_bytes()))
        .transpose()?;
    let image_path = image
        .map(|bytes| write_clipboard_payload(data_dir, &storage_id, "png", bytes))
        .transpose()
        .inspect_err(|_| {
            if let Some(name) = &text_path {
                let _ = std::fs::remove_file(clipboard_payload_dir(data_dir).join(name));
            }
        })?;
    Ok(ClipboardHistoryRecord {
        event_id: snapshot.event_id.clone(),
        source_node_id: snapshot.source_node_id.clone(),
        source_name: snapshot.source_name.clone(),
        clock: snapshot.clock.clone(),
        updated_at_ms: snapshot.updated_at_ms,
        recorded_at_ms,
        content_hash,
        text_preview: snapshot
            .text
            .as_deref()
            .map(|text| OnceLock::from(preview_text(text.as_bytes())))
            .unwrap_or_default(),
        text_path,
        image_path,
        text_len: snapshot.text.as_deref().map_or(0, str::len),
        image_len: image.map_or(0, |bytes| bytes.len()),
    })
}

pub(super) fn load_history_snapshot(
    data_dir: &Path,
    record: &ClipboardHistoryRecord,
) -> anyhow::Result<ClipboardSnapshot> {
    let HistoryPayload { text, image_png } = record.read_payload(data_dir)?;
    Ok(ClipboardSnapshot {
        event_id: record.event_id.clone(),
        source_node_id: record.source_node_id.clone(),
        source_name: record.source_name.clone(),
        clock: record.clock.clone(),
        text: text.map(Into::into),
        image_png: image_png.map(|bytes| BASE64.encode(bytes).into()),
        updated_at_ms: record.updated_at_ms,
    })
}

fn preview_text(bytes: &[u8]) -> String {
    let prefix = &bytes[..bytes.len().min(CLIPBOARD_HISTORY_PREVIEW_BYTES)];
    match std::str::from_utf8(prefix) {
        Ok(text) => text.to_owned(),
        Err(error) if error.error_len().is_none() => {
            String::from_utf8_lossy(&prefix[..error.valid_up_to()]).into_owned()
        }
        Err(_) => String::from_utf8_lossy(prefix).into_owned(),
    }
}

pub(super) fn validated_clipboard_image(
    snapshot: &ClipboardSnapshot,
) -> anyhow::Result<Option<Vec<u8>>> {
    anyhow::ensure!(
        !snapshot.event_id.trim().is_empty()
            && snapshot.event_id.len() <= 256
            && !snapshot.source_node_id.trim().is_empty()
            && snapshot.source_node_id.len() <= 256
            && snapshot.source_name.len() <= 256
            && snapshot.clock.node_id == snapshot.source_node_id
            && (snapshot.text.is_some() || snapshot.image_png.is_some()),
        "剪贴板事件标识或来源无效"
    );
    let encoded = snapshot.image_png.as_deref();
    if snapshot
        .text
        .as_deref()
        .is_some_and(|value| value.len() > CLIPBOARD_TEXT_LIMIT)
        || encoded.is_some_and(|value| value.len() > crate::model::CLIPBOARD_IMAGE_BASE64_LIMIT)
    {
        return Err(anyhow::anyhow!("剪贴板内容超过大小限制"));
    }
    let image = encoded.map(|value| BASE64.decode(value)).transpose()?;
    if image
        .as_ref()
        .is_some_and(|value| value.len() > CLIPBOARD_IMAGE_LIMIT)
    {
        return Err(anyhow::anyhow!("剪贴板内容超过大小限制"));
    }
    if image
        .as_deref()
        .is_some_and(|bytes| !crate::clipboard::is_valid_png(bytes))
    {
        return Err(anyhow::anyhow!("剪贴板图片不是有效的 PNG"));
    }
    Ok(image)
}

pub(super) fn prune_clipboard_history_records(
    history: &mut Vec<Arc<ClipboardHistoryRecord>>,
    config: &PersistedConfig,
    now: i64,
) {
    prune_clipboard_history_records_with_limit(history, config, now, MAX_CLIPBOARD_HISTORY_BYTES);
}

pub(super) fn prune_clipboard_history_records_with_limit(
    history: &mut Vec<Arc<ClipboardHistoryRecord>>,
    config: &PersistedConfig,
    now: i64,
    max_bytes: u64,
) {
    match config.clipboard_history_mode {
        ClipboardHistoryMode::Count => history.truncate(config.clipboard_history_count),
        ClipboardHistoryMode::Days => {
            let age = i64::from(config.clipboard_history_days) * CLIPBOARD_DAY_MS;
            let threshold = now.saturating_sub(age);
            history.retain(|record| record.recorded_at_ms >= threshold);
            history.truncate(MAX_CLIPBOARD_HISTORY_COUNT);
        }
    }
    let mut total_bytes = history
        .iter()
        .map(|record| (record.text_len as u64).saturating_add(record.image_len as u64))
        .sum::<u64>();
    while total_bytes > max_bytes && history.len() > 1 {
        let Some(record) = history.pop() else { break };
        total_bytes = total_bytes
            .saturating_sub((record.text_len as u64).saturating_add(record.image_len as u64));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ClipboardHistoryRecord {
    pub(super) event_id: String,
    pub(super) source_node_id: String,
    pub(super) source_name: String,
    pub(super) clock: crate::model::Hlc,
    pub(super) updated_at_ms: i64,
    pub(super) recorded_at_ms: i64,
    pub(super) content_hash: String,
    #[serde(skip)]
    text_preview: OnceLock<String>,
    pub(super) text_path: Option<String>,
    pub(super) image_path: Option<String>,
    pub(super) text_len: usize,
    pub(super) image_len: usize,
}

pub(super) struct ClipboardHistory {
    pub(super) records: Vec<Arc<ClipboardHistoryRecord>>,
    pub(super) revision: Uuid,
}

impl ClipboardHistory {
    fn record(&self, event_id: &str) -> Option<&Arc<ClipboardHistoryRecord>> {
        self.records
            .iter()
            .find(|record| record.event_id == event_id)
    }
}

struct HistoryPayload {
    text: Option<String>,
    image_png: Option<Vec<u8>>,
}

impl ClipboardHistoryRecord {
    fn read_payload(&self, data_dir: &Path) -> std::io::Result<HistoryPayload> {
        let directory = clipboard_payload_dir(data_dir);
        Ok(HistoryPayload {
            text: self
                .text_path
                .as_deref()
                .map(|path| std::fs::read_to_string(directory.join(path)))
                .transpose()?,
            image_png: self
                .image_path
                .as_deref()
                .map(|path| std::fs::read(directory.join(path)))
                .transpose()?,
        })
    }

    fn payload_names(&self) -> impl Iterator<Item = Cow<'_, str>> {
        self.text_path
            .iter()
            .chain(&self.image_path)
            .map(|name| Cow::Borrowed(name.as_str()))
            .chain(
                self.image_path
                    .as_deref()
                    .map(|name| Cow::Owned(clipboard_thumbnail_name(name))),
            )
    }

    fn preview(&self, data_dir: &Path) -> Option<String> {
        let name = self.text_path.as_ref()?;
        if let Some(preview) = self.text_preview.get() {
            return Some(preview.clone());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(clipboard_payload_dir(data_dir).join(name))
            .ok()?
            .take(CLIPBOARD_HISTORY_PREVIEW_BYTES as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        Some(
            self.text_preview
                .get_or_init(|| preview_text(&bytes))
                .clone(),
        )
    }
}

impl NodeRuntime {
    pub fn clipboard_status(&self) -> ClipboardStatus {
        self.clipboard_status.read().clone()
    }

    #[cfg(feature = "gui")]
    pub fn set_clipboard_status(&self, status: ClipboardStatus) {
        *self.clipboard_status.write() = status;
    }

    #[cfg(all(feature = "gui", not(target_os = "android")))]
    pub fn set_clipboard_available(&self, session: ClipboardSession) {
        self.set_clipboard_status(ClipboardStatus {
            session,
            available: true,
            retrying: false,
            message: None,
        });
    }

    #[cfg(feature = "gui")]
    pub fn set_clipboard_unavailable(
        &self,
        session: ClipboardSession,
        error: impl Into<String>,
        retrying: bool,
    ) {
        let detail = error.into();
        let message = match session {
            ClipboardSession::Wayland => format!(
                "Wayland 系统剪贴板不可用：{detail}。请启用 XWayland，或使用提供 data-control 协议的合成器"
            ),
            ClipboardSession::X11 => format!("X11 系统剪贴板不可用：{detail}"),
            ClipboardSession::Other => format!("系统剪贴板不可用：{detail}"),
            ClipboardSession::Unknown => format!("无法连接系统剪贴板：{detail}"),
        };
        self.set_clipboard_status(ClipboardStatus {
            session,
            available: false,
            retrying,
            message: Some(message),
        });
    }

    fn replace_history(
        &self,
        history: &mut ClipboardHistory,
        next: Vec<Arc<ClipboardHistoryRecord>>,
    ) -> anyhow::Result<()> {
        persist_clipboard_history(&self.data_dir, &next)?;
        // 每次最多新增一条。替换或裁剪时，仅在索引提交成功后删除失去引用的文件。
        if next.len() <= history.records.len() {
            let retained: HashSet<_> = next.iter().flat_map(|r| r.payload_names()).collect();
            let directory = clipboard_payload_dir(&self.data_dir);
            for name in history.records.iter().flat_map(|r| r.payload_names()) {
                if !retained.contains(name.as_ref()) {
                    remove_clipboard_temp_file(&directory.join(name.as_ref()));
                }
            }
        }
        history.records = next;
        history.revision = Uuid::new_v4();
        Ok(())
    }

    pub fn prune_clipboard_history(&self) -> usize {
        let _update_guard = self.clipboard_update.lock();
        let mut history = self.clipboard_history.lock();
        self.prune_clipboard_history_locked(&mut history, &self.config.lock().clone())
    }

    fn prune_clipboard_history_locked(
        &self,
        history: &mut ClipboardHistory,
        config: &PersistedConfig,
    ) -> usize {
        let mut next = history.records.clone();
        prune_clipboard_history_records(&mut next, config, now_millis());
        let removed = history.records.len() - next.len();
        if removed > 0 {
            if let Err(error) = self.replace_history(history, next) {
                eprintln!("保存剪贴板历史清理结果失败：{error}");
                return 0;
            }
        }
        removed
    }

    pub fn clipboard_history_list(
        &self,
        known_revision: Option<&str>,
    ) -> Option<ClipboardHistoryList> {
        let _update_guard = self.clipboard_update.lock();
        let mut history = self.clipboard_history.lock();
        let config = self.config.lock().clone();
        self.prune_clipboard_history_locked(&mut history, &config);
        let settings = history_settings(&config);
        let revision = format!(
            "{}-{:?}-{}-{}",
            history.revision, settings.mode, settings.count, settings.days
        );
        if known_revision == Some(&revision) {
            return None;
        }
        Some(ClipboardHistoryList {
            revision,
            settings,
            items: history
                .records
                .iter()
                .map(|record| self.history_item(record))
                .collect(),
        })
    }

    pub fn clipboard_history_detail(
        &self,
        event_id: &str,
    ) -> anyhow::Result<Option<ClipboardHistoryDetail>> {
        let history = self.clipboard_history.lock();
        let Some(record) = history.record(event_id) else {
            return Ok(None);
        };
        let snapshot =
            load_history_snapshot(&self.data_dir, record).context("读取剪贴板历史载荷失败")?;
        Ok(Some(ClipboardHistoryDetail {
            item: self.history_item(record),
            snapshot,
        }))
    }

    pub(crate) async fn clipboard_history_thumbnail(
        self: &Arc<Self>,
        event_id: String,
    ) -> Result<Option<Vec<u8>>, tokio::task::JoinError> {
        let worker = self.clipboard_preview_worker.clone().lock_owned().await;
        let runtime = self.clone();
        tokio::task::spawn_blocking(move || {
            let _worker = worker;
            runtime.read_clipboard_history_thumbnail(&event_id)
        })
        .await
    }

    pub(super) fn read_clipboard_history_thumbnail(&self, event_id: &str) -> Option<Vec<u8>> {
        let directory = clipboard_payload_dir(&self.data_dir);
        let (record, path, source) = {
            let history = self.clipboard_history.lock();
            let record = history.record(event_id)?;
            let image_name = record.image_path.as_deref()?;
            if !safe_clipboard_payload_name(image_name, "png") {
                return None;
            }
            let path = directory.join(clipboard_thumbnail_name(image_name));
            if let Some(bytes) = std::fs::read(&path)
                .ok()
                .filter(|bytes| crate::clipboard::is_valid_png(bytes))
            {
                return Some(bytes);
            }
            (
                record.clone(),
                path,
                std::fs::read(directory.join(image_name)).ok()?,
            )
        };
        let bytes = crate::clipboard::clipboard_thumbnail_png(
            &source,
            CLIPBOARD_THUMBNAIL_WIDTH,
            CLIPBOARD_THUMBNAIL_HEIGHT,
        )?;
        let history = self.clipboard_history.lock();
        // 清理或替换条目可以在解码期间继续；只为仍有效的条目落盘。
        if history
            .record(event_id)
            .is_some_and(|current| Arc::ptr_eq(current, &record))
        {
            let _ = crate::fsutil::atomic_write(&path, &bytes);
        }
        Some(bytes)
    }

    fn history_item(&self, record: &ClipboardHistoryRecord) -> ClipboardHistoryItem {
        ClipboardHistoryItem {
            event_id: record.event_id.clone(),
            source_node_id: record.source_node_id.clone(),
            source_name: record.source_name.clone(),
            updated_at_ms: record.updated_at_ms,
            recorded_at_ms: record.recorded_at_ms,
            has_text: record.text_path.is_some(),
            has_image: record.image_path.is_some(),
            text_preview: record.preview(&self.data_dir),
            size_bytes: (record.text_len as u64).saturating_add(record.image_len as u64),
        }
    }

    pub fn clear_clipboard_history(&self) -> anyhow::Result<usize> {
        let _update_guard = self.clipboard_update.lock();
        let mut history = self.clipboard_history.lock();
        let count = history.records.len();
        if count > 0 {
            self.replace_history(&mut history, Vec::new())?;
        }
        Ok(count)
    }
}

enum ClipboardSource<'a> {
    #[cfg(all(any(feature = "gui", test), not(target_os = "android")))]
    System,
    Local,
    Peer(&'a str),
}

#[derive(Default)]
pub(super) struct RecentClipboardEvents {
    ids: HashSet<Arc<str>>,
    order: VecDeque<(Instant, Arc<str>)>,
}

impl RecentClipboardEvents {
    fn evict_first(&mut self) {
        if let Some((_, id)) = self.order.pop_front() {
            self.ids.remove(&id);
        }
    }

    fn contains(&mut self, id: &str) -> bool {
        while self
            .order
            .front()
            .is_some_and(|(seen, _)| seen.elapsed() >= Duration::from_secs(600))
        {
            self.evict_first();
        }
        self.ids.contains(id)
    }

    fn record(&mut self, id: &str) {
        if self.order.len() >= MAX_SEEN_CLIPBOARD_EVENTS {
            self.evict_first();
        }
        let id: Arc<str> = id.into();
        self.ids.insert(id.clone());
        self.order.push_back((Instant::now(), id));
    }
}

#[derive(Debug)]
pub(crate) enum ClipboardWriteError {
    Paused,
    Invalid(String),
    Storage(anyhow::Error),
}

struct AcceptedClipboard {
    snapshot: ClipboardSnapshot,
    history: anyhow::Result<()>,
}

impl AcceptedClipboard {
    fn require_history(self) -> Result<ClipboardSnapshot, ClipboardWriteError> {
        self.history
            .context("当前剪贴板已更新，保存历史失败")
            .map_err(ClipboardWriteError::Storage)?;
        Ok(self.snapshot)
    }
}

impl NodeRuntime {
    pub(crate) fn receive_clipboard(&self, peer_id: &str, mut snapshot: ClipboardSnapshot) -> bool {
        if snapshot.source_name.len() <= 256 && snapshot.source_name.trim().is_empty() {
            snapshot.source_name = self.peer_name(peer_id).unwrap_or_else(|| "远端设备".into());
        }
        let result = self.accept_clipboard_locked(
            &mut self.clipboard_update.lock(),
            snapshot,
            None,
            ClipboardSource::Peer(peer_id),
        );
        match result {
            Ok(Some(accepted)) => {
                if let Err(error) = accepted.history {
                    eprintln!("当前剪贴板已更新，保存历史失败：{error:#}");
                }
                true
            }
            Ok(None) => false,
            Err(error) => {
                eprintln!("处理对端剪贴板失败：{error:#}");
                false
            }
        }
    }

    fn accept_clipboard_locked(
        &self,
        recent: &mut RecentClipboardEvents,
        snapshot: ClipboardSnapshot,
        image: Option<&[u8]>,
        source: ClipboardSource<'_>,
    ) -> anyhow::Result<Option<AcceptedClipboard>> {
        let newer = match self.clipboard.lock().snapshot.as_ref() {
            // 当前事件在重启或去重窗口过期后仍只应用一次。
            Some(current) if current.event_id == snapshot.event_id => return Ok(None),
            Some(current) => snapshot.clock.compare(&current.clock).is_gt(),
            None => true,
        };
        let now = now_millis();
        if recent.contains(&snapshot.event_id) {
            return Ok(None);
        }
        let decoded = if matches!(source, ClipboardSource::Peer(_)) {
            validated_clipboard_image(&snapshot)?
        } else {
            None
        };
        let image = image.or(decoded.as_deref());
        if newer {
            persist_clipboard_current(&self.data_dir, &snapshot).context("保存当前剪贴板失败")?;
        }
        let history = self.upsert_clipboard_history_locked(&snapshot, image, now);
        if !newer && history.is_err() {
            return history.context("保存剪贴板历史失败").map(|()| None);
        }
        // 当前快照或旧事件的历史已写入，此时可以去重。
        recent.record(&snapshot.event_id);
        if !newer {
            return Ok(None);
        }
        self.clock.observe(&snapshot.clock);
        {
            let mut clipboard = self.clipboard.lock();
            clipboard.snapshot = Some(snapshot.clone());
            clipboard.preview_png = None;
            #[cfg(not(target_os = "android"))]
            {
                clipboard.pending_system_write = self.profile == NodeProfile::Desktop
                    && matches!(source, ClipboardSource::Local | ClipboardSource::Peer(_));
                if clipboard.pending_system_write {
                    self.system_clipboard_ready.notify_one();
                }
            }
        }
        self.clipboard_changes
            .send_replace(Some(snapshot.event_id.clone()));
        match source {
            ClipboardSource::Peer(_) if self.is_android_profile() => {}
            ClipboardSource::Peer(peer_id) => self.send_to_peers_except(
                Some(peer_id),
                WireMessage::ClipboardSnapshot {
                    snapshot: snapshot.clone(),
                },
            ),
            _ => self.send_to_peers_except(
                None,
                WireMessage::ClipboardUpdate {
                    event: snapshot.clone().into(),
                },
            ),
        }
        Ok(Some(AcceptedClipboard { snapshot, history }))
    }

    fn upsert_clipboard_history_locked(
        &self,
        snapshot: &ClipboardSnapshot,
        image: Option<&[u8]>,
        recorded_at_ms: i64,
    ) -> anyhow::Result<()> {
        let content_hash = crate::clipboard::payload_hash(snapshot.text.as_deref(), image);
        let mut history = self.clipboard_history.lock();
        let duplicate_index = history.records.iter().position(|record| {
            record.event_id == snapshot.event_id || record.content_hash == content_hash
        });
        // 先写入替换用的载荷，再修改索引或删除旧记录。
        // 这样磁盘或权限失败时，
        // 旧历史条目及其载荷仍然可用于恢复。
        let record = write_clipboard_history_record(
            &self.data_dir,
            snapshot,
            image,
            recorded_at_ms,
            content_hash,
        )?;
        let record = Arc::new(record);
        let mut next = history.records.clone();
        if let Some(index) = duplicate_index {
            next.remove(index);
        }
        next.insert(0, record.clone());
        let config = self.config.lock().clone();
        prune_clipboard_history_records(&mut next, &config, recorded_at_ms);
        if let Err(error) = self.replace_history(&mut history, next) {
            for name in record.payload_names() {
                remove_clipboard_temp_file(
                    &clipboard_payload_dir(&self.data_dir).join(name.as_ref()),
                );
            }
            return Err(error);
        }
        Ok(())
    }

    /// 系统读操作可能等待其他应用。若共享状态期间已更新，保留较新的事件。
    #[cfg(all(any(feature = "gui", test), not(target_os = "android")))]
    pub(crate) fn create_local_clipboard(
        &self,
        text: Option<String>,
        image_png: Option<Vec<u8>>,
        observed_event_id: Option<&str>,
    ) -> Result<Option<ClipboardSnapshot>, ClipboardWriteError> {
        let mut recent = self.clipboard_update.lock();
        if self.clipboard_event_id().as_deref() != observed_event_id {
            return Ok(None);
        }
        let source_name = self.node.read().node_name.clone();
        match self.write_local_clipboard_locked(
            &mut recent,
            text,
            image_png,
            source_name,
            ClipboardSource::System,
        ) {
            Ok(accepted) => {
                if let Err(error) = accepted.history {
                    eprintln!("当前剪贴板已更新，保存历史失败：{error:#}");
                }
                Ok(Some(accepted.snapshot))
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn create_local_clipboard_named(
        &self,
        text: Option<String>,
        image_png: Option<Vec<u8>>,
        source_name: String,
    ) -> Result<ClipboardSnapshot, ClipboardWriteError> {
        self.write_local_clipboard_locked(
            &mut self.clipboard_update.lock(),
            text,
            image_png,
            source_name,
            ClipboardSource::Local,
        )?
        .require_history()
    }

    fn write_local_clipboard_locked(
        &self,
        recent: &mut RecentClipboardEvents,
        text: Option<String>,
        image_png: Option<Vec<u8>>,
        source_name: String,
        source: ClipboardSource<'_>,
    ) -> Result<AcceptedClipboard, ClipboardWriteError> {
        let invalid = |message: &str| ClipboardWriteError::Invalid(message.into());
        if !self.sync_enabled.load(Ordering::SeqCst) {
            return Err(ClipboardWriteError::Paused);
        }
        if source_name.len() > 256
            || text
                .as_ref()
                .is_some_and(|value| value.len() > crate::model::CLIPBOARD_TEXT_LIMIT)
        {
            return Err(invalid("剪贴板来源或大小无效"));
        }
        if let Some(image) = image_png.as_deref() {
            if image.len() > CLIPBOARD_IMAGE_LIMIT {
                return Err(invalid("图片超过 16 MiB 限制"));
            }
            if !crate::clipboard::is_valid_png(image) {
                return Err(invalid("剪贴板图片不是有效的 PNG"));
            }
        }
        if text.is_none() && image_png.is_none() {
            return Err(invalid("剪贴板内容为空"));
        }
        let snapshot = ClipboardSnapshot {
            event_id: Uuid::new_v4().to_string(),
            source_node_id: self.node_id(),
            source_name,
            clock: self.clock.tick(),
            text: text.map(Into::into),
            image_png: image_png
                .as_deref()
                .map(|bytes| BASE64.encode(bytes).into()),
            updated_at_ms: now_millis(),
        };
        self.accept_clipboard_locked(recent, snapshot, image_png.as_deref(), source)
            .map_err(ClipboardWriteError::Storage)?
            .ok_or_else(|| invalid("剪贴板已被更新，请重试"))
    }

    pub(crate) fn restore_clipboard_history(
        &self,
        event_id: &str,
    ) -> Result<Option<ClipboardSnapshot>, ClipboardWriteError> {
        let mut recent = self.clipboard_update.lock();
        let HistoryPayload { text, image_png } = {
            let history = self.clipboard_history.lock();
            let Some(record) = history.record(event_id) else {
                return Ok(None);
            };
            record
                .read_payload(&self.data_dir)
                .context("读取剪贴板历史载荷失败")
                .map_err(ClipboardWriteError::Storage)?
        };
        let source_name = self.node.read().node_name.clone();
        self.write_local_clipboard_locked(
            &mut recent,
            text,
            image_png,
            source_name,
            ClipboardSource::Local,
        )?
        .require_history()
        .map(Some)
    }

    pub fn clipboard_snapshot(&self) -> Option<ClipboardSnapshot> {
        self.clipboard.lock().snapshot.clone()
    }

    pub(crate) async fn clipboard_preview_png(
        self: &Arc<Self>,
        event_id: String,
        expected_clock: Option<&str>,
    ) -> Result<Option<axum::body::Bytes>, tokio::task::JoinError> {
        let worker = self.clipboard_preview_worker.clone().lock_owned().await;
        let (image, clock) = {
            let clipboard = self.clipboard.lock();
            let Some(snapshot) = clipboard
                .snapshot
                .as_ref()
                .filter(|s| s.event_id == event_id)
            else {
                return Ok(None);
            };
            if expected_clock
                .is_some_and(|expected| clipboard_clock_key(&snapshot.clock) != expected)
            {
                return Ok(None);
            }
            if let Some(preview) = &clipboard.preview_png {
                return Ok(Some(preview.clone()));
            }
            let Some(image) = snapshot.image_png.clone() else {
                return Ok(None);
            };
            (image, snapshot.clock.clone())
        };
        let runtime = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            // 请求中途断开时，已开始的解码仍持有唯一的预览处理名额。
            let _worker = worker;
            let bytes = BASE64.decode(image.as_bytes()).ok()?;
            let preview = axum::body::Bytes::from(crate::clipboard::clipboard_preview_png(&bytes)?);
            let mut clipboard = runtime.clipboard.lock();
            let current = clipboard.snapshot.as_ref()?;
            if current.event_id != event_id || current.clock != clock {
                return None;
            }
            clipboard.preview_png = Some(preview.clone());
            Some(preview)
        })
        .await
    }

    pub(crate) fn read_clipboard_snapshot(
        &self,
        known: Option<(&str, &str)>,
    ) -> ClipboardSnapshotRead {
        let clipboard = self.clipboard.lock();
        if clipboard.snapshot.as_ref().zip(known).is_some_and(
            |(snapshot, (known_event_id, known_clock))| {
                snapshot.event_id == known_event_id
                    && clipboard_clock_key(&snapshot.clock) == known_clock
            },
        ) {
            return ClipboardSnapshotRead::Unchanged;
        }
        ClipboardSnapshotRead::Current(clipboard.snapshot.clone())
    }

    #[cfg(all(any(feature = "gui", test), not(target_os = "android")))]
    pub(crate) fn clipboard_event_id(&self) -> Option<String> {
        self.clipboard
            .lock()
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.event_id.clone())
    }

    #[cfg(all(any(feature = "gui", test), not(target_os = "android")))]
    pub(crate) fn take_system_clipboard_write(&self) -> Option<ClipboardSnapshot> {
        let mut clipboard = self.clipboard.lock();
        if std::mem::take(&mut clipboard.pending_system_write) {
            clipboard.snapshot.clone()
        } else {
            None
        }
    }

    #[cfg(all(feature = "gui", not(target_os = "android")))]
    pub(crate) fn wait_for_system_clipboard_write(&self, timeout: Duration) {
        let mut clipboard = self.clipboard.lock();
        if !clipboard.pending_system_write {
            self.system_clipboard_ready
                .wait_for(&mut clipboard, timeout);
        }
    }
}
