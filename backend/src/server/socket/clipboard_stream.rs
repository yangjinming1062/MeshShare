use crate::model::{
    ClipboardSnapshot, ClipboardStreamStart, ClipboardValue, WireMessage,
    CLIPBOARD_IMAGE_BASE64_LIMIT, CLIPBOARD_TEXT_LIMIT,
};

pub(super) const CHUNK_BYTES: usize = 64 * 1024;

pub(super) fn clipboard_snapshot(message: &WireMessage) -> Option<ClipboardSnapshot> {
    match message {
        WireMessage::ClipboardSnapshot { snapshot } => Some(snapshot.clone()),
        WireMessage::ClipboardUpdate { event } => Some(event.clone().into_snapshot(String::new())),
        _ => None,
    }
}

pub(super) fn needs_stream(snapshot: &ClipboardSnapshot) -> bool {
    6 * snapshot.text.as_deref().map_or(0, str::len)
        + snapshot.image_png.as_deref().map_or(0, str::len)
        + 16 * 1024
        > CHUNK_BYTES
}

pub(super) struct OutgoingClipboard {
    parts: [Option<ClipboardValue>; 2],
    offset: usize,
}

impl OutgoingClipboard {
    pub(super) fn new(mut snapshot: ClipboardSnapshot) -> (ClipboardStreamStart, Self) {
        let parts = [snapshot.text.take(), snapshot.image_png.take()];
        let start = ClipboardStreamStart {
            snapshot,
            text_bytes: parts[0].as_deref().map(str::len),
            image_base64_bytes: parts[1].as_deref().map(str::len),
        };
        (start, Self { parts, offset: 0 })
    }
}

impl Iterator for OutgoingClipboard {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Self::Item> {
        for part in &mut self.parts {
            let Some(value) = part.as_deref() else {
                continue;
            };
            let end = (self.offset + CHUNK_BYTES).min(value.len());
            let chunk = value.as_bytes()[self.offset..end].to_vec();
            if end == value.len() {
                *part = None;
                self.offset = 0;
            } else {
                self.offset = end;
            }
            if !chunk.is_empty() {
                return Some(chunk);
            }
        }
        None
    }
}

pub(super) struct IncomingClipboard {
    snapshot: ClipboardSnapshot,
    parts: [IncomingPart; 2],
}

#[derive(Default)]
struct IncomingPart {
    length: Option<usize>,
    bytes: Vec<u8>,
}

impl IncomingClipboard {
    pub(super) fn new(start: ClipboardStreamStart) -> Option<Self> {
        let ClipboardStreamStart {
            snapshot,
            text_bytes,
            image_base64_bytes,
        } = start;
        if snapshot.text.is_some()
            || snapshot.image_png.is_some()
            || (text_bytes.is_none() && image_base64_bytes.is_none())
            || text_bytes.is_some_and(|size| size > CLIPBOARD_TEXT_LIMIT)
            || image_base64_bytes.is_some_and(|size| size > CLIPBOARD_IMAGE_BASE64_LIMIT)
        {
            return None;
        }
        Some(Self {
            snapshot,
            parts: [text_bytes, image_base64_bytes].map(|length| IncomingPart {
                length,
                ..Default::default()
            }),
        })
    }

    pub(super) fn append(&mut self, mut chunk: &[u8]) -> bool {
        if chunk.is_empty() || chunk.len() > CHUNK_BYTES {
            return false;
        }
        for part in &mut self.parts {
            let remaining = part.length.unwrap_or(0) - part.bytes.len();
            let count = remaining.min(chunk.len());
            if count == 0 {
                continue;
            }
            if part.bytes.is_empty() {
                part.bytes.reserve_exact(remaining);
            }
            part.bytes.extend_from_slice(&chunk[..count]);
            chunk = &chunk[count..];
        }
        chunk.is_empty()
    }

    pub(super) fn complete(&self) -> bool {
        self.parts
            .iter()
            .all(|part| part.bytes.len() == part.length.unwrap_or(0))
    }

    pub(super) fn finish(mut self) -> Result<ClipboardSnapshot, std::string::FromUtf8Error> {
        let [text, image] = self.parts.map(|part| {
            part.length
                .map(|_| String::from_utf8(part.bytes).map(ClipboardValue::from))
                .transpose()
        });
        self.snapshot.text = text?;
        self.snapshot.image_png = image?;
        Ok(self.snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Hlc;

    fn snapshot(text: &str, image: &str) -> ClipboardSnapshot {
        ClipboardSnapshot {
            event_id: "event".into(),
            source_node_id: "node".into(),
            source_name: "device".into(),
            clock: Hlc {
                physical_ms: 1,
                logical: 0,
                node_id: "node".into(),
            },
            text: Some(text.into()),
            image_png: Some(image.into()),
            updated_at_ms: 1,
        }
    }

    #[test]
    fn streams_bounded_frames_and_reassembles_split_utf8() {
        let text = "a".repeat(CHUNK_BYTES - 1) + "你好";
        let image = "eA==".repeat(CHUNK_BYTES);
        let (start, outgoing) = OutgoingClipboard::new(snapshot(&text, &image));
        assert!(start.snapshot.text.is_none());
        assert!(start.snapshot.image_png.is_none());
        let mut incoming = IncomingClipboard::new(start).unwrap();
        for chunk in outgoing {
            assert!(chunk.len() <= CHUNK_BYTES);
            assert!(!incoming.complete());
            assert!(incoming.append(&chunk));
        }
        assert!(incoming.complete());
        let complete = incoming.finish().unwrap();
        assert_eq!(complete.text.as_deref(), Some(text.as_str()));
        assert_eq!(complete.image_png.as_deref(), Some(image.as_str()));
    }

    #[test]
    fn enforces_declared_lengths_and_never_marks_partial_content_complete() {
        let (mut start, _) = OutgoingClipboard::new(snapshot("hi", "eA=="));
        let mut incoming = IncomingClipboard::new(start.clone()).unwrap();
        assert!(incoming.append(b"hi"));
        assert!(!incoming.complete());
        assert!(!incoming.append(b"eA==trailing bytes"));
        start.text_bytes = Some(CLIPBOARD_TEXT_LIMIT + 1);
        assert!(IncomingClipboard::new(start).is_none());
    }
}
