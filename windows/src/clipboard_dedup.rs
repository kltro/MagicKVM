use std::io::Cursor;

use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DigestOrigin {
    Local,
    Remote,
}

/// 跨设备剪贴板 SHA-256 单槽内容去重器，消除 Win+V 回环的同时避免跨类型（如文本→图片→重复制旧文本）误杀
#[derive(Debug, Default)]
pub struct ClipboardDeduplicator {
    last_digest: Option<[u8; 32]>,
    last_origin: Option<DigestOrigin>,
}

/// 单槽待写入远端剪贴板载荷（带单调代次，防止旧写入失败回滚覆盖新内容或复活已清理载荷）
#[derive(Debug, Default)]
pub struct PendingRemoteSlot<T> {
    generation: u64,
    pending: Option<T>,
}

impl<T> PendingRemoteSlot<T> {
    pub fn new() -> Self {
        Self {
            generation: 0,
            pending: None,
        }
    }

    pub fn set(&mut self, value: T) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.pending = Some(value);
        self.generation
    }

    pub fn take(&mut self) -> Option<(u64, T)> {
        self.pending.take().map(|v| (self.generation, v))
    }

    pub fn restore_if_current(&mut self, gen: u64, value: T) -> bool {
        if self.generation == gen && self.pending.is_none() {
            self.pending = Some(value);
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }
}

impl ClipboardDeduplicator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn digest_for_text(text: &str) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(b"text:");
        hasher.update(text.as_bytes());
        hasher.finalize().into()
    }

    pub fn digest_for_rgba(w: u32, h: u32, rgba: &[u8]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(b"rgba:");
        hasher.update(w.to_le_bytes());
        hasher.update(h.to_le_bytes());
        hasher.update(rgba);
        hasher.finalize().into()
    }

    /// 优先将 PNG 解码为规范化 RGBA 像素摘要；即使被 Win+V / CF_DIB 重新压缩编码，只要像素相同即命中去重
    pub fn digest_for_png_bytes(png_data: &[u8]) -> [u8; 32] {
        if let Some((w, h, rgba)) = decode_png_to_rgba(png_data) {
            return Self::digest_for_rgba(w, h, &rgba);
        }
        let mut hasher = Sha256::new();
        hasher.update(b"png:");
        hasher.update(png_data);
        hasher.finalize().into()
    }

    pub fn matches_digest(&self, digest: [u8; 32]) -> bool {
        self.last_digest == Some(digest)
    }

    pub fn is_remote_echo_digest(&self, digest: [u8; 32]) -> bool {
        self.last_digest == Some(digest) && self.last_origin == Some(DigestOrigin::Remote)
    }

    pub fn commit_remote_digest(&mut self, digest: [u8; 32]) {
        self.last_digest = Some(digest);
        self.last_origin = Some(DigestOrigin::Remote);
    }

    pub fn commit_local_digest(&mut self, digest: [u8; 32]) {
        self.last_digest = Some(digest);
        self.last_origin = Some(DigestOrigin::Local);
    }

    /// 允许本机用户主动重新复制同一段文本；仅拦截远端刚写入后触发的 Win+V 回环
    pub fn should_send_local_text(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        let d = Self::digest_for_text(text);
        if self.is_remote_echo_digest(d) {
            return false;
        }
        self.commit_local_digest(d);
        true
    }

    /// 对图片保留摘要去重（避免 Windows PNG + CF_DIB 双阶段写入导致大图片重复发包）
    pub fn should_send_local_png(&mut self, png_data: &[u8]) -> bool {
        if png_data.is_empty() {
            return false;
        }
        let d = Self::digest_for_png_bytes(png_data);
        if self.last_digest == Some(d) {
            return false;
        }
        self.commit_local_digest(d);
        true
    }

    pub fn should_accept_and_mark_text(&mut self, text: &str) -> bool {
        let d = Self::digest_for_text(text);
        if self.last_digest == Some(d) {
            return false;
        }
        self.commit_remote_digest(d);
        true
    }

    pub fn should_accept_and_mark_png(&mut self, png_data: &[u8]) -> bool {
        let d = Self::digest_for_png_bytes(png_data);
        if self.last_digest == Some(d) {
            return false;
        }
        self.commit_remote_digest(d);
        true
    }

    /// 仅当本次文本摘要与当前已同步内容不同时返回 true 并记录摘要
    pub fn mark_sent_text(&mut self, text: &str) -> bool {
        let d = Self::digest_for_text(text);
        if self.last_digest == Some(d) {
            return false;
        }
        self.commit_local_digest(d);
        true
    }

    /// 仅当本次图片摘要与当前已同步内容不同时返回 true 并记录摘要
    pub fn mark_sent_png(&mut self, png_data: &[u8]) -> bool {
        let d = Self::digest_for_png_bytes(png_data);
        if self.last_digest == Some(d) {
            return false;
        }
        self.commit_local_digest(d);
        true
    }

    /// 强制记录最新发送摘要（供用户手动点击“立即同步剪贴板”使用）
    pub fn force_mark_text(&mut self, text: &str) {
        self.commit_local_digest(Self::digest_for_text(text));
    }

    pub fn force_mark_png(&mut self, png_data: &[u8]) {
        self.commit_local_digest(Self::digest_for_png_bytes(png_data));
    }

    pub fn reset(&mut self) {
        self.last_digest = None;
        self.last_origin = None;
    }
}

fn decode_png_to_rgba(png_data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let decoder = png::Decoder::new(Cursor::new(png_data));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let w = info.width;
    let h = info.height;
    let raw = &buf[..info.buffer_size()];

    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(raw),
        png::ColorType::Rgb => {
            for px in raw.chunks_exact(3) {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in raw {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in raw.chunks_exact(2) {
                rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
        }
        _ => return None,
    }
    Some((w, h, rgba))
}
