#[cfg(feature = "gui")]
use crate::model::ClipboardSession;
#[cfg(all(feature = "gui", not(target_os = "android")))]
use crate::model::{ClipboardSnapshot, ClipboardStatus};
#[cfg(all(feature = "gui", not(target_os = "android")))]
use crate::runtime::ClipboardWriteError;
#[cfg(feature = "gui")]
use crate::runtime::NodeRuntime;
#[cfg(all(feature = "gui", not(target_os = "android")))]
use arboard::{Clipboard, Error as ClipboardError, ImageData};
#[cfg(all(feature = "gui", not(target_os = "android")))]
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use image::Limits;
use image::{imageops::FilterType, DynamicImage, ImageFormat, ImageReader};
use sha2::{Digest, Sha256};
#[cfg(all(feature = "gui", not(target_os = "android")))]
use std::borrow::Cow;
use std::io::Cursor;
#[cfg(all(feature = "gui", target_os = "linux"))]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(feature = "gui")]
use std::sync::Arc;
#[cfg(all(feature = "gui", not(target_os = "android")))]
use std::thread;
#[cfg(all(feature = "gui", not(target_os = "android")))]
use std::time::Duration;

const MAX_CLIPBOARD_IMAGE_DIMENSION: u32 = 8_192;
const MAX_CLIPBOARD_IMAGE_ALLOCATION: u64 = 128 * 1024 * 1024;
#[cfg(all(feature = "gui", not(target_os = "android")))]
type ClipboardPayload = (Option<String>, Option<ImageData<'static>>);

#[cfg(all(feature = "gui", not(target_os = "android")))]
struct ClipboardRead {
    payload: Option<ClipboardPayload>,
    complete: bool,
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
pub fn start_monitor(runtime: Arc<NodeRuntime>) {
    let changes = ClipboardChanges::new();
    thread::Builder::new()
        .name("meshshare-clipboard".to_string())
        .spawn(move || monitor_loop(runtime, changes))
        .expect("clipboard monitor thread");
}

#[cfg(all(feature = "gui", target_os = "android"))]
pub fn start_monitor(runtime: Arc<NodeRuntime>) {
    runtime.set_clipboard_unavailable(
        ClipboardSession::Other,
        "Android App 不自动监听系统剪贴板，请通过共享剪贴板面板手动操作",
        false,
    );
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
fn monitor_loop(runtime: Arc<NodeRuntime>, changes: ClipboardChanges) {
    const POLL_INTERVAL: Duration = Duration::from_millis(350);
    let session = current_session();
    let mut observed = ObservedClipboard::default();
    'monitor: loop {
        if runtime.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        let mut clipboard = match Clipboard::new() {
            Ok(value) => {
                runtime.set_clipboard_available(session);
                value
            }
            Err(error) => {
                runtime.set_clipboard_unavailable(session, error.to_string(), true);
                thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        let mut last_change = None;
        let mut write_retry: Option<(ClipboardSnapshot, u64)> = None;
        loop {
            if runtime.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                break 'monitor;
            }
            let observed_event_id = runtime.clipboard_event_id();
            let retry = write_retry.take();
            let write = runtime
                .take_system_clipboard_write()
                .map(|snapshot| (snapshot, None))
                .or_else(|| {
                    let (snapshot, generation) = retry?;
                    retry_is_current(
                        &snapshot,
                        generation,
                        observed_event_id.as_deref(),
                        &changes,
                    )
                    .then_some((snapshot, Some(generation)))
                });
            if let Some((snapshot, retry_generation)) = write {
                let initial_generation = if retry_generation.is_none() {
                    changes.current()
                } else {
                    None
                };
                let allow_write = || {
                    retry_generation.is_none_or(|generation| {
                        retry_is_current(
                            &snapshot,
                            generation,
                            runtime.clipboard_event_id().as_deref(),
                            &changes,
                        )
                    })
                };
                #[cfg(target_os = "macos")]
                let result = {
                    let has_image = snapshot.image_png.is_some();
                    let result = objc2::rc::autoreleasepool(|_| {
                        write_snapshot(&mut clipboard, &snapshot, allow_write)
                    });
                    if has_image {
                        release_image_allocations();
                    }
                    result
                };
                #[cfg(not(target_os = "macos"))]
                let result = write_snapshot(&mut clipboard, &snapshot, allow_write);
                match result {
                    Ok(hash) => {
                        if let Some(hash) = hash {
                            observed = ObservedClipboard {
                                hash,
                                rejection: None,
                            };
                        }
                        runtime.set_clipboard_available(session);
                        continue;
                    }
                    Err(error) => {
                        eprintln!("写入系统剪贴板失败：{error}");
                        runtime.set_clipboard_unavailable(session, error, true);
                        if let Some(generation) = initial_generation {
                            write_retry = Some((snapshot, generation));
                            runtime.wait_for_system_clipboard_write(POLL_INTERVAL);
                            continue;
                        }
                    }
                }
            }
            if !runtime
                .sync_enabled
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                runtime.wait_for_system_clipboard_write(Duration::from_millis(500));
                continue;
            }
            let generation = changes.current();
            if generation.is_none() || generation != last_change {
                let read = read_payload(&mut clipboard);
                if runtime.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    break 'monitor;
                }
                // 文字和图片分开读取。若两次读取之间又发生复制，下一轮重新读取。
                if generation.is_none() || generation == changes.current() {
                    match read {
                        Ok(read) => {
                            let handled = if let Some(payload) = read.payload {
                                match sync_system_clipboard_payload(
                                    &runtime,
                                    payload,
                                    observed_event_id.as_deref(),
                                    &mut observed,
                                ) {
                                    Ok(handled) => handled,
                                    Err(error) => {
                                        runtime.set_clipboard_unavailable(
                                            session,
                                            format!("{error:#}"),
                                            true,
                                        );
                                        runtime.wait_for_system_clipboard_write(
                                            Duration::from_secs(2),
                                        );
                                        continue;
                                    }
                                }
                            } else {
                                observed = ObservedClipboard::default();
                                true
                            };
                            // 部分读取时，下次可以重试这一代。
                            if handled && read.complete {
                                last_change = generation;
                            }
                        }
                        Err(error) => {
                            runtime.set_clipboard_unavailable(session, error, true);
                            thread::sleep(Duration::from_secs(2));
                            break;
                        }
                    }
                }
            }
            if let Some(reason) = &observed.rejection {
                runtime.set_clipboard_status(ClipboardStatus {
                    session,
                    available: false,
                    retrying: false,
                    message: Some(reason.clone()),
                });
            } else {
                runtime.set_clipboard_available(session);
            }
            let delay = if generation.is_none() && observed.rejection.is_some() {
                Duration::from_secs(2)
            } else {
                POLL_INTERVAL
            };
            runtime.wait_for_system_clipboard_write(delay);
        }
    }
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
fn retry_is_current(
    snapshot: &ClipboardSnapshot,
    generation: u64,
    event_id: Option<&str>,
    changes: &ClipboardChanges,
) -> bool {
    // 上次写失败后，本机的复制或新的共享事件都应优先处理。
    event_id == Some(snapshot.event_id.as_str()) && changes.current() == Some(generation)
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
#[derive(Default)]
struct ObservedClipboard {
    hash: String,
    rejection: Option<String>,
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
impl ObservedClipboard {
    fn publish(
        &mut self,
        hash: String,
        publish: impl FnOnce() -> Result<(), ClipboardWriteError>,
    ) -> anyhow::Result<bool> {
        if hash == self.hash {
            return Ok(true);
        }
        self.rejection = match publish() {
            Ok(()) => None,
            Err(ClipboardWriteError::Invalid(reason)) => Some(reason),
            Err(ClipboardWriteError::Paused) => return Ok(false),
            Err(ClipboardWriteError::Storage(error)) => return Err(error),
        };
        self.hash = hash;
        Ok(true)
    }
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
fn sync_system_clipboard_payload(
    runtime: &NodeRuntime,
    (text, image): ClipboardPayload,
    observed_event_id: Option<&str>,
    observed: &mut ObservedClipboard,
) -> anyhow::Result<bool> {
    #[cfg(target_os = "macos")]
    let large_image = image
        .as_ref()
        .is_some_and(|image| image.bytes.len() >= 16 * 1024 * 1024);
    let hash = system_payload_hash(text.as_deref(), image.as_ref());
    let result = observed.publish(hash, move || {
        let image_png = image
            .map(|image| {
                encode_image(image).ok_or_else(|| {
                    ClipboardWriteError::Invalid(
                        "系统剪贴板图片无法编码为 PNG 或像素尺寸超限".into(),
                    )
                })
            })
            .transpose()?;
        runtime
            .create_local_clipboard(text, image_png, observed_event_id)
            .map(|_| ())
    });
    #[cfg(target_os = "macos")]
    if large_image {
        release_image_allocations();
    }
    result
}

#[cfg(all(feature = "gui", target_os = "macos"))]
fn release_image_allocations() {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut libc::malloc_zone_t, goal: usize) -> usize;
    }
    // 图片转换结束后回收系统分配器保留的空闲页，避免大块像素缓冲继续计入进程内存。
    unsafe {
        malloc_zone_pressure_relief(libc::malloc_default_zone(), 0);
    }
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
struct ClipboardChanges {
    #[cfg(target_os = "linux")]
    x11: Option<Arc<AtomicU64>>,
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
impl ClipboardChanges {
    fn new() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            x11: Self::observe_x11(),
        }
    }

    #[cfg(target_os = "linux")]
    fn observe_x11() -> Option<Arc<AtomicU64>> {
        use gtk::prelude::{DisplayExtManual, ObjectExt};

        // Wayland 会话中的 arboard 可能使用 data-control 或回退 XWayland，无法用 X11 通知判断两者。
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return None;
        }
        let display = gtk::gdk::Display::default()?;
        if !display.backend().is_x11() || !display.supports_selection_notification() {
            return None;
        }
        let generation = Arc::new(AtomicU64::new(0));
        let owner_changes = generation.clone();
        let clipboard = gtk::Clipboard::for_display(&display, &gtk::gdk::SELECTION_CLIPBOARD);
        clipboard.connect_local("owner-change", false, move |_| {
            owner_changes.fetch_add(1, Ordering::Relaxed);
            None
        });
        Some(generation)
    }

    fn current(&self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        {
            use objc2::rc::autoreleasepool;
            use objc2_app_kit::NSPasteboard;
            Some(autoreleasepool(|_| {
                NSPasteboard::generalPasteboard().changeCount() as u64
            }))
        }
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
            // Win32 返回零时无法判断是否更新，仍读取剪贴板。
            let count = unsafe { GetClipboardSequenceNumber() };
            (count != 0).then_some(u64::from(count))
        }
        #[cfg(target_os = "linux")]
        {
            self.x11
                .as_ref()
                .map(|generation| generation.load(Ordering::Relaxed))
        }
    }
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
fn current_session() -> ClipboardSession {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            ClipboardSession::Wayland
        } else if std::env::var_os("DISPLAY").is_some() {
            ClipboardSession::X11
        } else {
            ClipboardSession::Unknown
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        ClipboardSession::Other
    }
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
fn read_payload(clipboard: &mut Clipboard) -> Result<ClipboardRead, String> {
    let text = match clipboard.get_text() {
        Ok(value) if !value.is_empty() => Some(value),
        Ok(_) | Err(ClipboardError::ContentNotAvailable) => None,
        Err(error) => return Err(error.to_string()),
    };
    // 图片读取失败在 Wayland 等环境很常见；文字可用时继续同步文字，
    // 只有两者都取不到才算剪贴板不可用。
    let (image, complete) = match clipboard.get_image() {
        Ok(value) => (Some(value), true),
        Err(ClipboardError::ContentNotAvailable) => (None, true),
        Err(_) if text.is_some() => (None, false),
        Err(error) => return Err(error.to_string()),
    };
    Ok(ClipboardRead {
        payload: (text.is_some() || image.is_some()).then_some((text, image)),
        complete,
    })
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
fn encode_image(image: ImageData<'_>) -> Option<Vec<u8>> {
    let (width, height) = (
        u32::try_from(image.width).ok()?,
        u32::try_from(image.height).ok()?,
    );
    if width > MAX_CLIPBOARD_IMAGE_DIMENSION
        || height > MAX_CLIPBOARD_IMAGE_DIMENSION
        || image.bytes.len() as u64 > MAX_CLIPBOARD_IMAGE_ALLOCATION
    {
        return None;
    }
    let rgba = image::RgbaImage::from_raw(width, height, image.bytes.into_owned())?;
    encode_png(DynamicImage::ImageRgba8(rgba))
}

/// 系统返回的是像素，PNG 的编码方式可能与写入前不同。
#[cfg(all(feature = "gui", not(target_os = "android")))]
fn system_payload_hash(text: Option<&str>, image: Option<&ImageData<'_>>) -> String {
    let mut hasher = ring::digest::Context::new(&ring::digest::SHA256);
    if let Some(image) = image {
        hasher.update(b"rgba\0");
        hasher.update(&image.width.to_le_bytes());
        hasher.update(&image.height.to_le_bytes());
        hasher.update(&image.bytes);
    }
    if let Some(text) = text {
        hasher.update(b"text\0");
        hasher.update(text.as_bytes());
    }
    crate::fsutil::sha256_hex(hasher.finish())
}

pub(crate) fn decode_png(bytes: &[u8]) -> Result<DynamicImage, String> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_CLIPBOARD_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_CLIPBOARD_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_CLIPBOARD_IMAGE_ALLOCATION);
    reader.limits(limits);
    reader.decode().map_err(|error| error.to_string())
}

pub(crate) fn is_valid_png(bytes: &[u8]) -> bool {
    let Some(mut reader) = png_rows(bytes, png::Transformations::EXPAND) else {
        return false;
    };
    if reader
        .output_buffer_size()
        .is_none_or(|size| size as u64 > MAX_CLIPBOARD_IMAGE_ALLOCATION)
    {
        return false;
    }
    loop {
        match reader.next_row() {
            Ok(Some(_)) => {}
            Ok(None) => return true,
            Err(_) => return false,
        }
    }
}

fn png_rows(
    bytes: &[u8],
    transformation: png::Transformations,
) -> Option<png::Reader<Cursor<&[u8]>>> {
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: MAX_CLIPBOARD_IMAGE_ALLOCATION as usize,
        },
    );
    let header = decoder.read_header_info().ok()?;
    if header.width > MAX_CLIPBOARD_IMAGE_DIMENSION || header.height > MAX_CLIPBOARD_IMAGE_DIMENSION
    {
        return None;
    }
    decoder.set_transformations(transformation);
    // 验证像素流时不保留展示和历史不需要的图像元数据。
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.read_info().ok()
}

pub(crate) fn clipboard_preview_png(bytes: &[u8]) -> Option<Vec<u8>> {
    const EDGE: u32 = 720;
    let mut reader = png_rows(bytes, png::Transformations::normalize_to_color8())?;
    let (source_width, source_height) = reader.info().size();
    let edge = source_width.max(source_height);
    if edge <= EDGE || reader.info().interlaced {
        return None;
    }
    let scale = |size: u32| ((size * EDGE + edge / 2) / edge).max(1);
    let preview = sample_png(
        &mut reader,
        [0, 0, source_width, source_height],
        scale(source_width),
        scale(source_height),
    )?;
    encode_png(preview)
}

pub(crate) fn clipboard_thumbnail_png(bytes: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    const OVERSAMPLE: u32 = 8;
    let mut reader = png_rows(bytes, png::Transformations::normalize_to_color8())?;
    let (source_width, source_height) = reader.info().size();
    let crop_width = source_width.min(source_height * width / height);
    let crop_height = source_height.min(source_width * height / width);
    // 大图按行取样后做三角滤波；小图和隔行图走完整解码。
    let thumbnail = if crop_width >= width * OVERSAMPLE
        && crop_height >= height * OVERSAMPLE
        && !reader.info().interlaced
    {
        let thumbnail = sample_png(
            &mut reader,
            [
                (source_width - crop_width) / 2,
                (source_height - crop_height) / 2,
                crop_width,
                crop_height,
            ],
            width * OVERSAMPLE,
            height * OVERSAMPLE,
        )?;
        // 历史载荷可能自写入后已损坏，中心裁剪结束后仍检查后续像素。
        while reader.next_row().ok()?.is_some() {}
        thumbnail.resize_exact(width, height, FilterType::Triangle)
    } else {
        drop(reader);
        decode_png(bytes)
            .ok()?
            .resize_to_fill(width, height, FilterType::Triangle)
    };
    encode_png(thumbnail)
}

fn sample_png(
    reader: &mut png::Reader<Cursor<&[u8]>>,
    [left, top, source_width, source_height]: [u32; 4],
    width: u32,
    height: u32,
) -> Option<DynamicImage> {
    let color = reader.output_color_type().0;
    let channels = color.samples();
    let mut pixels = Vec::with_capacity(width as usize * height as usize * channels);
    let source_coordinate = |index, target, source| (index * 2 + 1) * source / (target * 2);
    let offsets: Vec<_> = (0..width)
        .map(|x| (left + source_coordinate(x, width, source_width)) as usize * channels)
        .collect();
    let mut target_y = 0;
    for y in 0..top + source_height {
        let row = reader.next_row().ok()??;
        if y == top + source_coordinate(target_y, height, source_height) {
            for &offset in &offsets {
                pixels.extend_from_slice(row.data().get(offset..offset + channels)?);
            }
            target_y += 1;
            if target_y == height {
                break;
            }
        }
    }
    use png::ColorType::*;
    Some(match color {
        Grayscale => DynamicImage::ImageLuma8(image::GrayImage::from_raw(width, height, pixels)?),
        GrayscaleAlpha => {
            DynamicImage::ImageLumaA8(image::GrayAlphaImage::from_raw(width, height, pixels)?)
        }
        Rgb => DynamicImage::ImageRgb8(image::RgbImage::from_raw(width, height, pixels)?),
        Rgba => DynamicImage::ImageRgba8(image::RgbaImage::from_raw(width, height, pixels)?),
        Indexed => return None,
    })
}

fn encode_png(image: DynamicImage) -> Option<Vec<u8>> {
    let mut output = Cursor::new(Vec::new());
    image.write_to(&mut output, ImageFormat::Png).ok()?;
    Some(output.into_inner())
}

pub fn payload_hash(text: Option<&str>, image_png: Option<&[u8]>) -> String {
    let mut hasher = Sha256::new();
    if let Some(text) = text {
        hasher.update(b"text\0");
        hasher.update(text.as_bytes());
    }
    if let Some(image) = image_png {
        hasher.update(b"image/png\0");
        hasher.update(image);
    }
    format!("{:x}", hasher.finalize())
}

#[cfg(all(feature = "gui", not(target_os = "android")))]
fn write_snapshot(
    clipboard: &mut Clipboard,
    snapshot: &ClipboardSnapshot,
    allow_write: impl FnOnce() -> bool,
) -> Result<Option<String>, String> {
    if let Some(encoded) = snapshot.image_png.as_deref() {
        let bytes = BASE64
            .decode(encoded.as_bytes())
            .map_err(|error| error.to_string())?;
        let decoded = decode_png(&bytes)?.into_rgba8();
        let image = ImageData {
            width: decoded.width() as usize,
            height: decoded.height() as usize,
            bytes: Cow::Owned(decoded.into_raw()),
        };
        let hash = system_payload_hash(None, Some(&image));
        // 解码大图期间可能发生新的复制，调用系统写入前再次确认。
        if !allow_write() {
            return Ok(None);
        }
        clipboard
            .set_image(image)
            .map_err(|error| error.to_string())?;
        return Ok(Some(hash));
    }
    if let Some(text) = snapshot.text.as_deref() {
        let hash = system_payload_hash(Some(text), None);
        if !allow_write() {
            return Ok(None);
        }
        clipboard
            .set_text(text)
            .map_err(|error| error.to_string())?;
        return Ok(Some(hash));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::is_valid_png;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    #[test]
    #[cfg(all(feature = "gui", not(target_os = "android")))]
    fn only_new_content_retries_permanent_system_clipboard_errors() {
        use crate::runtime::ClipboardWriteError;

        let mut observed = super::ObservedClipboard::default();
        assert!(observed
            .publish("oversize".into(), || {
                Err(ClipboardWriteError::Invalid("图片超过 16 MiB 限制".into()))
            })
            .unwrap());
        assert!(observed
            .publish("oversize".into(), || panic!(
                "should not encode the same image again"
            ))
            .unwrap());
        assert_eq!(observed.rejection.as_deref(), Some("图片超过 16 MiB 限制"));
        assert!(observed
            .publish("new copy".into(), || {
                Err(ClipboardWriteError::Storage(anyhow::anyhow!(
                    "disk unavailable"
                )))
            })
            .is_err());
        assert!(observed.publish("new copy".into(), || Ok(())).unwrap());
        assert!(observed.rejection.is_none());
    }

    #[test]
    fn large_history_thumbnail_keeps_center_crop_and_transparency() {
        let rgba = RgbaImage::from_fn(1200, 600, |x, _| {
            if (200..1000).contains(&x) {
                Rgba([0, 120, 0, 128])
            } else {
                Rgba([255, 0, 0, 255])
            }
        });
        let source = super::encode_png(DynamicImage::ImageRgba8(rgba)).unwrap();
        let thumbnail = super::clipboard_thumbnail_png(&source, 96, 72).unwrap();
        let decoded = super::decode_png(&thumbnail).unwrap().into_rgba8();
        assert_eq!(decoded.dimensions(), (96, 72));
        assert!(decoded
            .pixels()
            .all(|pixel| *pixel == Rgba([0, 120, 0, 128])));
    }

    #[test]
    fn history_thumbnail_rejects_corrupt_rows_after_the_center_crop() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 800, 1600);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_compression(png::Compression::NoCompression);
            let pixels = vec![32; 800 * 1600];
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap();
        }
        assert!(super::clipboard_thumbnail_png(&bytes, 96, 72).is_some());
        bytes.truncate(bytes.len() * 4 / 5);
        assert!(super::clipboard_thumbnail_png(&bytes, 96, 72).is_none());
    }

    #[test]
    #[ignore = "读取 MESHSHARE_BENCH_PNG 指定的输入，比较首次缩略图生成"]
    fn thumbnail_measure_real_png() {
        use std::{hint::black_box, time::Instant};

        let input = std::fs::read(std::env::var_os("MESHSHARE_BENCH_PNG").unwrap()).unwrap();
        let workload =
            std::env::var("MESHSHARE_BENCH_THUMBNAIL").unwrap_or_else(|_| "sample".into());
        let generate = match workload.as_str() {
            "sample" => super::clipboard_thumbnail_png,
            "full" => |bytes: &[u8], width, height| {
                let decoded = super::decode_png(bytes).ok()?;
                super::encode_png(decoded.resize_to_fill(
                    width,
                    height,
                    super::FilterType::Triangle,
                ))
            },
            _ => panic!("MESHSHARE_BENCH_THUMBNAIL must be full or sample"),
        };
        let mut elapsed: Vec<_> = (0..41)
            .map(|_| {
                let start = Instant::now();
                black_box(generate(&input, 96, 72).unwrap());
                start.elapsed()
            })
            .collect();
        elapsed.sort_unstable();
        println!(
            "{workload}, {} bytes, p50 {:?}, p95 {:?}",
            input.len(),
            elapsed[20],
            elapsed[38]
        );
    }

    #[test]
    fn png_validation_rejects_excessive_dimensions() {
        let image = DynamicImage::ImageRgba8(RgbaImage::from_pixel(8_193, 1, Rgba([0, 0, 0, 255])));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .expect("encode png");
        assert!(!is_valid_png(&bytes));
    }

    #[test]
    fn png_validation_checks_image_data_after_the_header() {
        let image = DynamicImage::ImageRgba8(RgbaImage::from_pixel(16, 16, Rgba([3, 5, 7, 255])));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        assert!(is_valid_png(&bytes));
        let idat = bytes.windows(4).position(|chunk| chunk == b"IDAT").unwrap();
        bytes.truncate(idat + 6);
        assert!(!is_valid_png(&bytes));
    }
}
