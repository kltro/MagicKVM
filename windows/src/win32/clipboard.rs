use std::ffi::OsString;
use std::io::Cursor;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, GlobalFree, HGLOBAL, HWND};
use windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    GetOpenClipboardWindow, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowThreadProcessId};

use crate::clipboard_dedup::{ClipboardDeduplicator, PendingRemoteSlot};

pub const MAX_INLINE_IMAGE_BYTES: usize = 30 * 1024 * 1024;

pub enum ClipboardPayload {
    Files(Vec<PathBuf>),
    ImagePNG(Vec<u8>),
    Text(String),
}

pub enum PreparedClipboardWrite {
    Text {
        utf16: Vec<u16>,
        digest: [u8; 32],
        byte_len: usize,
        previously_failed: bool,
    },
    ImagePNG {
        png_data: Vec<u8>,
        dib_bytes: Option<Vec<u8>>,
        digest: [u8; 32],
        previously_failed: bool,
    },
    Files {
        wide_paths: Vec<u16>,
        count: usize,
        previously_failed: bool,
    },
}

impl PreparedClipboardWrite {
    fn digest(&self) -> Option<[u8; 32]> {
        match self {
            PreparedClipboardWrite::Text { digest, .. } => Some(*digest),
            PreparedClipboardWrite::ImagePNG { digest, .. } => Some(*digest),
            PreparedClipboardWrite::Files { .. } => None,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            PreparedClipboardWrite::Text { .. } => "文本",
            PreparedClipboardWrite::ImagePNG { .. } => "图片",
            PreparedClipboardWrite::Files { .. } => "文件",
        }
    }

    fn previously_failed(&self) -> bool {
        match self {
            PreparedClipboardWrite::Text { previously_failed, .. }
            | PreparedClipboardWrite::ImagePNG { previously_failed, .. }
            | PreparedClipboardWrite::Files { previously_failed, .. } => *previously_failed,
        }
    }

    fn mark_failed(&mut self) {
        match self {
            PreparedClipboardWrite::Text { previously_failed, .. }
            | PreparedClipboardWrite::ImagePNG { previously_failed, .. }
            | PreparedClipboardWrite::Files { previously_failed, .. } => {
                *previously_failed = true;
            }
        }
    }

    fn summary(&self) -> String {
        match self {
            PreparedClipboardWrite::Text { byte_len, .. } => format!("bytes={byte_len}"),
            PreparedClipboardWrite::ImagePNG { png_data, .. } => {
                format!("bytes={}", png_data.len())
            }
            PreparedClipboardWrite::Files { count, .. } => format!("count={count}"),
        }
    }
}

pub struct ClipboardBridge {
    last_seq: Mutex<u32>,
    owner_hwnd: AtomicIsize,
    dedup: Mutex<ClipboardDeduplicator>,
    pending_remote: Mutex<PendingRemoteSlot<PreparedClipboardWrite>>,
}

impl ClipboardBridge {
    pub fn new() -> Self {
        let seq = unsafe { GetClipboardSequenceNumber() };
        Self {
            last_seq: Mutex::new(seq),
            owner_hwnd: AtomicIsize::new(0),
            dedup: Mutex::new(ClipboardDeduplicator::new()),
            pending_remote: Mutex::new(PendingRemoteSlot::new()),
        }
    }

    /// 绑定主窗口 HWND 作为剪贴板所有者（Win32 规范要求 EmptyClipboard 前 OpenClipboard 必须传入非空窗口句柄）
    pub fn set_owner_hwnd(&self, hwnd: HWND) {
        self.owner_hwnd.store(hwnd as isize, Ordering::SeqCst);
    }

    pub fn owner_hwnd_raw(&self) -> HWND {
        self.owner_hwnd.load(Ordering::SeqCst) as HWND
    }

    pub fn mark_current_handled(&self) {
        let seq = unsafe { GetClipboardSequenceNumber() };
        *self.last_seq.lock().unwrap() = seq;
    }

    pub fn reset_dedup_and_mark_handled(&self) {
        self.dedup.lock().unwrap().reset();
        self.mark_current_handled();
    }

    pub fn clear_pending_and_reset_dedup(&self) {
        self.pending_remote.lock().unwrap().clear();
        self.dedup.lock().unwrap().reset();
    }

    pub fn has_pending_remote_write(&self) -> bool {
        self.pending_remote.lock().unwrap().has_pending()
    }

    pub fn set_pending_remote_write(&self, prepared: PreparedClipboardWrite) {
        self.pending_remote.lock().unwrap().set(prepared);
    }

    /// 在后台线程完成文本 UTF-16、图片 DIB 转码与 SHA-256 摘要计算，不碰 Win32 剪贴板 API
    pub fn prepare_remote_write(payload: ClipboardPayload) -> Option<PreparedClipboardWrite> {
        match payload {
            ClipboardPayload::Text(text) => {
                if text.is_empty() {
                    return None;
                }
                let digest = ClipboardDeduplicator::digest_for_text(&text);
                let byte_len = text.len();
                let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                Some(PreparedClipboardWrite::Text {
                    utf16,
                    digest,
                    byte_len,
                    previously_failed: false,
                })
            }
            ClipboardPayload::ImagePNG(png_data) => {
                if png_data.is_empty() || png_data.len() > MAX_INLINE_IMAGE_BYTES {
                    return None;
                }
                let digest = ClipboardDeduplicator::digest_for_png_bytes(&png_data);
                let dib_bytes = png_to_dib_v3(&png_data);
                Some(PreparedClipboardWrite::ImagePNG {
                    png_data,
                    dib_bytes,
                    digest,
                    previously_failed: false,
                })
            }
            ClipboardPayload::Files(paths) => {
                if paths.is_empty() {
                    return None;
                }
                let mut wide_paths: Vec<u16> = Vec::new();
                for p in &paths {
                    wide_paths.extend(p.as_os_str().encode_wide());
                    wide_paths.push(0);
                }
                wide_paths.push(0); // 双零结尾
                Some(PreparedClipboardWrite::Files {
                    wide_paths,
                    count: paths.len(),
                    previously_failed: false,
                })
            }
        }
    }

    /// 必须在创建 `owner_hwnd` 的 GUI 线程调用：读取并同步本机剪贴板变更
    pub fn read_changes_if_needed(&self) -> Option<ClipboardPayload> {
        let hwnd = self.owner_hwnd_raw();
        if hwnd.is_null() {
            return None;
        }
        let seq = unsafe { GetClipboardSequenceNumber() };
        {
            let last = self.last_seq.lock().unwrap();
            if seq == *last {
                return None;
            }
        }

        let payload = unsafe {
            if !open_clipboard_with_retry(hwnd) {
                let diag = describe_clipboard_open_failure();
                crate::diagnostics::warn(
                    "clipboard",
                    &format!("读取剪贴板失败（保留序列号待下次同步）: {diag}"),
                );
                return None;
            }
            let result = read_clipboard_locked();
            let _ = CloseClipboard();
            result
        };

        *self.last_seq.lock().unwrap() = seq;
        // 本机剪贴板已产生最新系统状态，作废更早失败的待补写远端载荷，防止陈旧内容覆盖本机新复制
        self.pending_remote.lock().unwrap().clear();

        match payload {
            Some(ClipboardPayload::Text(ref t)) => {
                if !self.dedup.lock().unwrap().should_send_local_text(t) {
                    return None;
                }
            }
            Some(ClipboardPayload::ImagePNG(ref png)) => {
                if !self.dedup.lock().unwrap().should_send_local_png(png) {
                    return None;
                }
            }
            Some(ClipboardPayload::Files(_)) | None => {
                self.dedup.lock().unwrap().reset();
            }
        }
        payload
    }

    /// 强制读取当前剪贴板并同步序列号（供“立即同步剪贴板”按钮使用，在 GUI 线程执行）
    pub fn read_current_forced(&self) -> Option<ClipboardPayload> {
        let hwnd = self.owner_hwnd_raw();
        let seq = unsafe { GetClipboardSequenceNumber() };
        let payload = unsafe {
            if !open_clipboard_with_retry(hwnd) {
                let diag = describe_clipboard_open_failure();
                crate::diagnostics::warn("clipboard", &format!("强制同步剪贴板失败: {diag}"));
                return None;
            }
            let result = read_clipboard_locked();
            let _ = CloseClipboard();
            result
        };
        *self.last_seq.lock().unwrap() = seq;
        self.pending_remote.lock().unwrap().clear();
        match payload {
            Some(ClipboardPayload::Text(ref t)) => self.dedup.lock().unwrap().force_mark_text(t),
            Some(ClipboardPayload::ImagePNG(ref png)) => self.dedup.lock().unwrap().force_mark_png(png),
            Some(ClipboardPayload::Files(_)) | None => self.dedup.lock().unwrap().reset(),
        }
        payload
    }

    /// 必须在创建 `owner_hwnd` 的 GUI 线程调用：将待写入槽中的远端剪贴板写入 Windows 剪贴板。
    /// 严格在 `OpenClipboard`/`EmptyClipboard`/`SetClipboardData`/`CloseClipboard` 全流程成功后再提交去重与序列号；
    /// 失败时绝不污染去重器，并保留载荷等待系统解锁或鼠标再次切入时自动补写。
    pub fn flush_pending_remote_write_on_gui_thread(&self) -> bool {
        let hwnd = self.owner_hwnd_raw();
        if hwnd.is_null() {
            return false;
        }
        let Some((gen, mut item)) = self.pending_remote.lock().unwrap().take() else {
            return false;
        };

        if let Some(digest) = item.digest() {
            let current_seq = unsafe { GetClipboardSequenceNumber() };
            let seq_unchanged = current_seq == *self.last_seq.lock().unwrap();
            if seq_unchanged && self.dedup.lock().unwrap().matches_digest(digest) {
                self.mark_current_handled();
                return true;
            }
        }

        let write_res = unsafe { write_prepared_clipboard_locked(hwnd, &item) };
        match write_res {
            Ok(()) => {
                match item.digest() {
                    Some(digest) => self.dedup.lock().unwrap().commit_remote_digest(digest),
                    None => self.dedup.lock().unwrap().reset(),
                }
                self.mark_current_handled();
                if item.previously_failed() {
                    crate::diagnostics::info(
                        "clipboard",
                        &format!(
                            "待写入远端{}剪贴板补写成功: {}",
                            item.label(),
                            item.summary()
                        ),
                    );
                }
                true
            }
            Err(reason) => {
                crate::diagnostics::warn(
                    "clipboard",
                    &format!(
                        "写入远端{}剪贴板失败（已保留待重试）: {}, {reason}",
                        item.label(),
                        item.summary()
                    ),
                );
                item.mark_failed();
                self.pending_remote
                    .lock()
                    .unwrap()
                    .restore_if_current(gen, item);
                false
            }
        }
    }

    /// 在 GUI 线程写入本机生成的文本（如点击复制本机 IP 或截图取色），写入成功才提交摘要，不自动回传对端
    pub fn write_local_text_on_gui_thread(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(prepared) = Self::prepare_remote_write(ClipboardPayload::Text(text.to_string())) {
            self.write_local_prepared_on_gui_thread("文本", prepared);
        }
    }

    /// 在 GUI 线程写入本机生成的 PNG 图片（如截图复制/共享），写入成功才提交摘要并更新序列号，避免重复广播
    pub fn write_local_image_png_on_gui_thread(&self, png_data: &[u8]) {
        if png_data.is_empty() || png_data.len() > MAX_INLINE_IMAGE_BYTES {
            return;
        }
        if let Some(prepared) = Self::prepare_remote_write(ClipboardPayload::ImagePNG(png_data.to_vec())) {
            self.write_local_prepared_on_gui_thread("图片", prepared);
        }
    }

    fn write_local_prepared_on_gui_thread(&self, label: &str, prepared: PreparedClipboardWrite) {
        let hwnd = self.owner_hwnd_raw();
        if hwnd.is_null() {
            return;
        }
        self.pending_remote.lock().unwrap().clear();
        match unsafe { write_prepared_clipboard_locked(hwnd, &prepared) } {
            Ok(()) => {
                if let Some(digest) = prepared.digest() {
                    self.dedup.lock().unwrap().commit_local_digest(digest);
                }
                self.mark_current_handled();
            }
            Err(reason) => {
                crate::diagnostics::warn(
                    "clipboard",
                    &format!("写入本机{label}剪贴板失败: {reason}"),
                );
            }
        }
    }
}

unsafe fn write_prepared_clipboard_locked(
    hwnd: HWND,
    item: &PreparedClipboardWrite,
) -> Result<(), String> {
    if !open_clipboard_with_retry(hwnd) {
        return Err(describe_clipboard_open_failure());
    }
    if EmptyClipboard() == 0 {
        let err = GetLastError();
        let _ = CloseClipboard();
        return Err(format!("EmptyClipboard 失败 err={err}"));
    }

    let ok = match item {
        PreparedClipboardWrite::Text { utf16, .. } => {
            let byte_len = utf16.len() * 2;
            let slice = std::slice::from_raw_parts(utf16.as_ptr() as *const u8, byte_len);
            set_global_bytes(CF_UNICODETEXT as u32, slice)
        }
        PreparedClipboardWrite::ImagePNG {
            png_data,
            dib_bytes,
            ..
        } => {
            let png_fmt = register_png_format();
            let mut any_ok = false;
            // 优先注册无损 PNG 格式作为第一顺位，避免聊天/办公软件读取无 DPI 元数据的 CF_DIB 导致放大发虚
            if png_fmt != 0 && set_global_bytes(png_fmt, png_data) {
                any_ok = true;
            }
            if let Some(ref dib) = dib_bytes {
                if set_global_bytes(CF_DIB as u32, dib) {
                    any_ok = true;
                }
            }
            any_ok
        }
        PreparedClipboardWrite::Files { wide_paths, .. } => {
            let header_size = std::mem::size_of::<DROPFILES>();
            let total_bytes = header_size + wide_paths.len() * 2;
            let hmem = GlobalAlloc(GMEM_MOVEABLE, total_bytes);
            if hmem.is_null() {
                false
            } else {
                let ptr = GlobalLock(hmem) as *mut u8;
                if ptr.is_null() {
                    let _ = GlobalFree(hmem);
                    false
                } else {
                    let df = DROPFILES {
                        pFiles: header_size as u32,
                        pt: windows_sys::Win32::Foundation::POINT { x: 0, y: 0 },
                        fNC: 0,
                        fWide: 1,
                    };
                    std::ptr::copy_nonoverlapping(
                        &df as *const DROPFILES as *const u8,
                        ptr,
                        header_size,
                    );
                    std::ptr::copy_nonoverlapping(
                        wide_paths.as_ptr() as *const u8,
                        ptr.add(header_size),
                        wide_paths.len() * 2,
                    );
                    let _ = GlobalUnlock(hmem);
                    if SetClipboardData(CF_HDROP as u32, hmem as _).is_null() {
                        let _ = GlobalFree(hmem);
                        false
                    } else {
                        true
                    }
                }
            }
        }
    };

    let set_err = if ok { 0 } else { GetLastError() };
    let _ = CloseClipboard();
    if ok {
        Ok(())
    } else {
        Err(format!("SetClipboardData 失败 err={set_err}"))
    }
}

unsafe fn open_clipboard_with_retry(hwnd: HWND) -> bool {
    for attempt in 0..5 {
        if OpenClipboard(hwnd) != 0 {
            return true;
        }
        if attempt < 4 {
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }
    false
}

unsafe fn describe_clipboard_open_failure() -> String {
    let err = GetLastError();
    let owner = GetOpenClipboardWindow();
    if owner.is_null() {
        return format!("err={err} ownerHwnd=null");
    }
    let mut pid: u32 = 0;
    let _ = GetWindowThreadProcessId(owner, &mut pid);

    let mut cls_buf = [0u16; 128];
    let cls_len = GetClassNameW(owner, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
    let cls = if cls_len > 0 {
        String::from_utf16_lossy(&cls_buf[..cls_len as usize])
    } else {
        String::from("?")
    };

    let mut proc_name = String::from("?");
    if pid != 0 {
        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !hproc.is_null() {
            let mut path_buf = [0u16; 260];
            let mut len = path_buf.len() as u32;
            if QueryFullProcessImageNameW(hproc, 0, path_buf.as_mut_ptr(), &mut len) != 0
                && len > 0
            {
                let full = String::from_utf16_lossy(&path_buf[..len as usize]);
                proc_name = full
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(&full)
                    .to_string();
            }
            let _ = CloseHandle(hproc);
        }
    }

    format!(
        "err={err} ownerHwnd=0x{:X} pid={pid} proc={proc_name} class={cls}",
        owner as usize
    )
}

unsafe fn set_global_bytes(format: u32, bytes: &[u8]) -> bool {
    let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
    if hmem.is_null() {
        return false;
    }
    let ptr = GlobalLock(hmem) as *mut u8;
    if !ptr.is_null() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(hmem);
        if SetClipboardData(format, hmem as _).is_null() {
            let _ = GlobalFree(hmem);
            false
        } else {
            true
        }
    } else {
        let _ = GlobalFree(hmem);
        false
    }
}

unsafe fn read_clipboard_locked() -> Option<ClipboardPayload> {
    // 1. 优先文件列表 CF_HDROP
    let hdrop_handle = GetClipboardData(CF_HDROP as u32);
    if !hdrop_handle.is_null() {
        let hdrop = hdrop_handle as HDROP;
        let count = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0);
        if count > 0 {
            let mut paths = Vec::with_capacity(count as usize);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
                if len > 0 {
                    let mut buf = vec![0u16; len as usize + 1];
                    let copied = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
                    if copied > 0 {
                        let os = OsString::from_wide(&buf[..copied as usize]);
                        paths.push(PathBuf::from(os));
                    }
                }
            }
            if !paths.is_empty() {
                return Some(ClipboardPayload::Files(paths));
            }
        }
    }

    // 2. 图片（先看原生 PNG 格式，再回退 CF_DIB）
    let png_fmt = register_png_format();
    if png_fmt != 0 {
        let h_png = GetClipboardData(png_fmt) as HGLOBAL;
        if let Some(bytes) = read_hglobal_bytes(h_png) {
            if bytes.len() <= MAX_INLINE_IMAGE_BYTES {
                return Some(ClipboardPayload::ImagePNG(bytes));
            }
        }
    }
    let h_dib = GetClipboardData(CF_DIB as u32) as HGLOBAL;
    if let Some(dib_bytes) = read_hglobal_bytes(h_dib) {
        if let Some(png_bytes) = dib_to_png(&dib_bytes) {
            if png_bytes.len() <= MAX_INLINE_IMAGE_BYTES {
                return Some(ClipboardPayload::ImagePNG(png_bytes));
            }
        }
    }

    // 3. 文本 CF_UNICODETEXT
    let h_text = GetClipboardData(CF_UNICODETEXT as u32) as HGLOBAL;
    if !h_text.is_null() {
        let ptr = GlobalLock(h_text) as *const u16;
        if !ptr.is_null() {
            let max_u16 = GlobalSize(h_text) / 2;
            let slice = std::slice::from_raw_parts(ptr, max_u16);
            let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            let text = String::from_utf16_lossy(&slice[..nul_pos]);
            let _ = GlobalUnlock(h_text);
            if !text.is_empty() {
                return Some(ClipboardPayload::Text(text));
            }
        }
    }

    None
}

unsafe fn read_hglobal_bytes(h: HGLOBAL) -> Option<Vec<u8>> {
    if h.is_null() {
        return None;
    }
    let size = GlobalSize(h);
    if size == 0 {
        return None;
    }
    let ptr = GlobalLock(h) as *const u8;
    if ptr.is_null() {
        return None;
    }
    let slice = std::slice::from_raw_parts(ptr, size);
    let out = slice.to_vec();
    let _ = GlobalUnlock(h);
    Some(out)
}

fn register_png_format() -> u32 {
    let name: Vec<u16> = "PNG\0".encode_utf16().collect();
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

fn png_to_dib_v3(png_data: &[u8]) -> Option<Vec<u8>> {
    let decoder = png::Decoder::new(Cursor::new(png_data));
    let mut reader = decoder.read_info().ok()?;
    let default_pppm = ((crate::win32::display::system_dpi() as f64) * 39.37007874015748).round() as i32;
    let (ppm_x, ppm_y) = match reader.info().pixel_dims {
        Some(pd) if pd.unit == png::Unit::Meter && pd.xppu > 0 && pd.yppu > 0 => {
            (pd.xppu as i32, pd.yppu as i32)
        }
        _ => (default_pppm, default_pppm),
    };
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let w = info.width;
    let h = info.height;
    let raw = &buf[..info.buffer_size()];

    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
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

    let hdr_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let mut out = vec![0u8; hdr_size + (w * h * 4) as usize];
    let hdr = BITMAPINFOHEADER {
        biSize: hdr_size as u32,
        biWidth: w as i32,
        biHeight: h as i32, // bottom-up DIB
        biPlanes: 1,
        biBitCount: 32,
        biCompression: 0, // BI_RGB
        biSizeImage: w * h * 4,
        biXPelsPerMeter: ppm_x,
        biYPelsPerMeter: ppm_y,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    unsafe {
        std::ptr::copy_nonoverlapping(&hdr as *const BITMAPINFOHEADER as *const u8, out.as_mut_ptr(), hdr_size);
    }

    let row_bytes = (w * 4) as usize;
    for y in 0..h as usize {
        let src_row = &rgba[(h as usize - 1 - y) * row_bytes..(h as usize - y) * row_bytes];
        let dst_row = &mut out[hdr_size + y * row_bytes..hdr_size + (y + 1) * row_bytes];
        for (src_px, dst_px) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
            // RGBA -> BGRA
            dst_px[0] = src_px[2];
            dst_px[1] = src_px[1];
            dst_px[2] = src_px[0];
            dst_px[3] = src_px[3];
        }
    }
    Some(out)
}

fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < std::mem::size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    let hdr: BITMAPINFOHEADER = unsafe { std::ptr::read_unaligned(dib.as_ptr() as *const BITMAPINFOHEADER) };
    let bpp = hdr.biBitCount;
    if hdr.biCompression != 0 || (bpp != 24 && bpp != 32) {
        return None;
    }
    let w = hdr.biWidth.unsigned_abs();
    let h = hdr.biHeight.unsigned_abs();
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return None;
    }
    let top_down = hdr.biHeight < 0;
    let bytes_per_pixel = (bpp / 8) as usize;
    let stride = ((w as usize * bytes_per_pixel) + 3) & !3;
    let pixel_offset = hdr.biSize as usize;
    if dib.len() < pixel_offset + stride * h as usize {
        return None;
    }

    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        let src_y = if top_down { y } else { h as usize - 1 - y };
        let src_row = &dib[pixel_offset + src_y * stride..pixel_offset + (src_y + 1) * stride];
        let dst_row = &mut rgba[y * (w as usize * 4)..(y + 1) * (w as usize * 4)];
        for x in 0..w as usize {
            let s = &src_row[x * bytes_per_pixel..];
            let d = &mut dst_row[x * 4..];
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = if bpp == 32 { s[3] } else { 255 };
        }
    }

    let mut png_out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_out, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
    }
    Some(png_out)
}
