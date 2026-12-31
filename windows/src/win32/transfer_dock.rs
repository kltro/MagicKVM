use std::ffi::c_void;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, GlobalFree, HGLOBAL, HWND,
    LPARAM, LRESULT, POINT, POINTL, RECT, S_FALSE, S_OK, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    EndPaint, GdiFlush, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ScreenToClient,
    SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
    DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HFONT, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::Com::{FORMATETC, STGMEDIUM, TYMED_HGLOBAL};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Ole::{
    DoDragDrop, OleInitialize, OleUninitialize, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
    CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_NONE,
};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, ShellExecuteW, DROPFILES, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, PostThreadMessageW, RegisterClassW, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, HWND_TOPMOST, LWA_ALPHA, MSG,
    SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, WM_APP, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_QUIT, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::canvas_ui::{PixelCanvas, SnipIcon};
use crate::crypto::PeerPlatform;
use crate::protocol::ScreenEdge;
use crate::transfer::{TransferProgressRecord, TransferStatus};
use crate::transfer_dock_layout::{
    compute_dock_sections, compute_dock_window_rect, partition_dock_records, DockRect,
    DockSectionsLayout,
};
use crate::win32::display::DisplayGeometry;

const DRAGDROP_S_DROP: HRESULT = 0x0004_0100;
const DRAGDROP_S_CANCEL: HRESULT = 0x0004_0101;
const DRAGDROP_S_USEDEFAULTCURSORS: HRESULT = 0x0004_0102;
const DV_E_FORMATETC: HRESULT = -2147221404; // 0x80040064
const OLE_E_ADVISENOTSUPPORTED: HRESULT = -2147221501; // 0x80040003
const MK_LBUTTON: u32 = 0x0001;
const DVASPECT_CONTENT: u32 = 1;
const DATADIR_GET: u32 = 1;

const WM_APP_DOCK_REFRESH: u32 = WM_APP + 101;

const IID_IUNKNOWN: GUID = GUID {
    data1: 0x0000_0000,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_IDATAOBJECT: GUID = GUID {
    data1: 0x0000_010E,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_IDROPSOURCE: GUID = GUID {
    data1: 0x0000_0121,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_IDROPTARGET: GUID = GUID {
    data1: 0x0000_0122,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_IENUMFORMATETC: GUID = GUID {
    data1: 0x0000_0103,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

pub trait FileTransferDockObserver: Send + Sync {
    fn on_drop_files(&self, paths: Vec<PathBuf>);
    fn on_pick_files(&self);
    fn on_clear_completed(&self);
    fn on_open_drop_dir(&self);
    fn on_exit_mode(&self);
}

#[derive(Clone)]
enum RecvDisplayEntry {
    Progress {
        title: String,
        subtitle: String,
        fraction: f64,
        is_failed: bool,
    },
    BatchDragAll {
        title: String,
        paths: Vec<PathBuf>,
    },
    FileDragItem {
        name: String,
        size_text: String,
        is_dir: bool,
        path: PathBuf,
        indented: bool,
    },
}

struct DockState {
    visible: bool,
    collapsed: bool,
    edge: ScreenEdge,
    peer_name: String,
    peer_platform: PeerPlatform,
    dpi_scale: f32,
    monitor_rect: DockRect,
    work_rect: DockRect,
    target_rect: DockRect,
    outgoing: Vec<TransferProgressRecord>,
    incoming_entries: Vec<RecvDisplayEntry>,
    send_scroll: usize,
    recv_scroll: usize,
    drop_hovered: bool,
    hovered_recv_row: Option<usize>,
    hovered_recv_reveal: Option<usize>,
    drag_down_pos: Option<(i32, i32)>,
    drag_paths: Vec<PathBuf>,
    mouse_tracked: bool,
    sta_tid: u32,
    hwnd_raw: usize,
}

impl DockState {
    fn recompute_target_rect(&mut self) {
        self.target_rect = compute_dock_window_rect(
            self.edge,
            self.collapsed,
            self.monitor_rect,
            self.work_rect,
            self.dpi_scale,
        );
    }
}

pub struct FileTransferDockManager {
    inner: Arc<Mutex<DockState>>,
    observer: Arc<dyn FileTransferDockObserver>,
    is_internal_drag: AtomicBool,
    refresh_pending: AtomicBool,
    shutting_down: AtomicBool,
}

impl FileTransferDockManager {
    pub fn start(observer: Arc<dyn FileTransferDockObserver>) -> Arc<Self> {
        let dpi = unsafe { GetDpiForSystem() };
        let dpi_scale = ((dpi as f32) / 96.0).clamp(1.0, 2.5);
        let inner = Arc::new(Mutex::new(DockState {
            visible: false,
            collapsed: false,
            edge: ScreenEdge::Right,
            peer_name: "对端设备".to_string(),
            peer_platform: PeerPlatform::Macos,
            dpi_scale,
            monitor_rect: DockRect::new(0, 0, 1920, 1080),
            work_rect: DockRect::new(0, 0, 1920, 1040),
            target_rect: DockRect::new(0, 0, 276, 420),
            outgoing: Vec::new(),
            incoming_entries: Vec::new(),
            send_scroll: 0,
            recv_scroll: 0,
            drop_hovered: false,
            hovered_recv_row: None,
            hovered_recv_reveal: None,
            drag_down_pos: None,
            drag_paths: Vec::new(),
            mouse_tracked: false,
            sta_tid: 0,
            hwnd_raw: 0,
        }));
        let mgr = Arc::new(Self {
            inner: Arc::clone(&inner),
            observer,
            is_internal_drag: AtomicBool::new(false),
            refresh_pending: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
        });
        let mgr_thread = Arc::clone(&mgr);
        let _ = thread::Builder::new()
            .name("magickvm-transfer-dock-sta".into())
            .spawn(move || {
                mgr_thread.sta_thread_main();
            });
        mgr
    }

    pub fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let tid = self.inner.lock().unwrap().sta_tid;
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
    }

    pub fn sync_state(
        &self,
        visible: bool,
        edge: ScreenEdge,
        peer_name: &str,
        peer_platform: PeerPlatform,
        transfers: &[TransferProgressRecord],
        display: &DisplayGeometry,
    ) {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let (outgoing, incoming) = partition_dock_records(transfers, 20);
        let incoming_entries = build_incoming_entries(&incoming);

        let tid = {
            let mut st = self.inner.lock().unwrap();
            let was_visible = st.visible;
            st.visible = visible;
            st.edge = edge;
            st.peer_name = peer_name.to_string();
            st.peer_platform = peer_platform;
            st.outgoing = outgoing;
            st.incoming_entries = incoming_entries;
            st.send_scroll = st.send_scroll.min(st.outgoing.len().saturating_sub(1));
            st.recv_scroll = st.recv_scroll.min(st.incoming_entries.len().saturating_sub(1));
            if !visible {
                st.collapsed = false;
                st.drop_hovered = false;
                st.send_scroll = 0;
                st.recv_scroll = 0;
                st.hovered_recv_row = None;
                st.hovered_recv_reveal = None;
                st.drag_down_pos = None;
                st.drag_paths.clear();
            } else if !was_visible {
                // 每次重新开启文件传输模式默认完整展开常驻
                st.collapsed = false;
            }

            let (mon_rect, work_rect) = query_edge_monitor_rects(edge, display);
            st.monitor_rect = mon_rect;
            st.work_rect = work_rect;
            st.recompute_target_rect();
            st.sta_tid
        };

        if tid != 0 && !self.refresh_pending.swap(true, Ordering::AcqRel) {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_APP_DOCK_REFRESH, 0, 0);
            }
        }
    }

    fn request_immediate_refresh(&self) {
        let tid = self.inner.lock().unwrap().sta_tid;
        if tid != 0 {
            self.refresh_pending.store(true, Ordering::Release);
            unsafe {
                let _ = PostThreadMessageW(tid, WM_APP_DOCK_REFRESH, 0, 0);
            }
        }
    }

    fn sta_thread_main(self: Arc<Self>) {
        unsafe {
            let _ = OleInitialize(std::ptr::null());
            let tid = windows_sys::Win32::System::Threading::GetCurrentThreadId();
            self.inner.lock().unwrap().sta_tid = tid;

            let hmod = GetModuleHandleW(std::ptr::null());
            let (hwnd, drop_target_ptr) = create_dock_window(hmod, Arc::clone(&self));
            {
                let mut st = self.inner.lock().unwrap();
                st.hwnd_raw = hwnd as usize;
                if st.visible {
                    let _ = PostThreadMessageW(tid, WM_APP_DOCK_REFRESH, 0, 0);
                }
            }

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_APP_DOCK_REFRESH {
                    self.refresh_pending.store(false, Ordering::Release);
                    if !hwnd.is_null() {
                        let (vis, rc) = {
                            let st = self.inner.lock().unwrap();
                            (st.visible, st.target_rect)
                        };
                        if vis {
                            let _ = SetWindowPos(
                                hwnd,
                                HWND_TOPMOST,
                                rc.left,
                                rc.top,
                                rc.width(),
                                rc.height(),
                                SWP_NOACTIVATE,
                            );
                            let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
                            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        } else {
                            let _ = ShowWindow(hwnd, SW_HIDE);
                        }
                    }
                    continue;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if !hwnd.is_null() {
                let _ = RevokeDragDrop(hwnd);
                let _ = DestroyWindow(hwnd);
            }
            if !drop_target_ptr.is_null() {
                dt_release(drop_target_ptr);
            }
            OleUninitialize();
        }
    }

    fn execute_recv_ole_drag(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        self.is_internal_drag.store(true, Ordering::SeqCst);
        unsafe {
            let data_obj = Box::into_raw(Box::new(DockDataObject {
                vtbl: &DOCK_DATA_OBJECT_VTBL,
                ref_count: AtomicU32::new(1),
                paths,
            }));
            let drop_src = Box::into_raw(Box::new(DockDropSource {
                vtbl: &DOCK_DROP_SOURCE_VTBL,
                ref_count: AtomicU32::new(1),
            }));
            let mut effect: u32 = DROPEFFECT_NONE;
            let _ = DoDragDrop(
                data_obj as *mut c_void,
                drop_src as *mut c_void,
                DROPEFFECT_COPY,
                &mut effect,
            );
            do_release(data_obj);
            ds_release(drop_src);
        }
        self.is_internal_drag.store(false, Ordering::SeqCst);
    }
}

fn query_edge_monitor_rects(edge: ScreenEdge, display: &DisplayGeometry) -> (DockRect, DockRect) {
    let vb = display.virtual_bounds();
    let probe = match edge {
        ScreenEdge::Left => POINT {
            x: vb.min_x().round() as i32 + 4,
            y: vb.mid_y().round() as i32,
        },
        ScreenEdge::Right => POINT {
            x: vb.max_x().round() as i32 - 4,
            y: vb.mid_y().round() as i32,
        },
        ScreenEdge::Top => POINT {
            x: vb.mid_x().round() as i32,
            y: vb.min_y().round() as i32 + 4,
        },
        ScreenEdge::Bottom => POINT {
            x: vb.mid_x().round() as i32,
            y: vb.max_y().round() as i32 - 4,
        },
    };
    unsafe {
        let hmon = MonitorFromPoint(probe, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) != 0 {
            let m = mi.rcMonitor;
            let w = mi.rcWork;
            return (
                DockRect {
                    left: m.left,
                    top: m.top,
                    right: m.right,
                    bottom: m.bottom,
                },
                DockRect {
                    left: w.left,
                    top: w.top,
                    right: w.right,
                    bottom: w.bottom,
                },
            );
        }
    }
    let pb = display.primary_bounds();
    let fallback = DockRect::new(
        pb.x.round() as i32,
        pb.y.round() as i32,
        pb.width.round() as i32,
        pb.height.round() as i32,
    );
    (fallback, fallback)
}

fn build_incoming_entries(incoming: &[TransferProgressRecord]) -> Vec<RecvDisplayEntry> {
    let mut entries = Vec::new();
    for rec in incoming {
        match &rec.status {
            TransferStatus::Completed if !rec.saved_paths.is_empty() => {
                if rec.saved_paths.len() == 1 {
                    let p = rec.saved_paths[0].clone();
                    let meta = make_file_meta(&p);
                    entries.push(RecvDisplayEntry::FileDragItem {
                        name: meta.0,
                        size_text: meta.1,
                        is_dir: meta.2,
                        path: p,
                        indented: false,
                    });
                } else {
                    entries.push(RecvDisplayEntry::BatchDragAll {
                        title: format!("收到 {} 项（拖此全选）", rec.saved_paths.len()),
                        paths: rec.saved_paths.clone(),
                    });
                    for p in &rec.saved_paths {
                        let meta = make_file_meta(p);
                        entries.push(RecvDisplayEntry::FileDragItem {
                            name: meta.0,
                            size_text: meta.1,
                            is_dir: meta.2,
                            path: p.clone(),
                            indented: true,
                        });
                    }
                }
            }
            TransferStatus::Failed(reason) => {
                entries.push(RecvDisplayEntry::Progress {
                    title: rec.title.clone(),
                    subtitle: format!("失败：{reason}"),
                    fraction: 0.0,
                    is_failed: true,
                });
            }
            _ => {
                let pct = (rec.fraction_completed() * 100.0).round() as i32;
                entries.push(RecvDisplayEntry::Progress {
                    title: rec.title.clone(),
                    subtitle: format!(
                        "{pct}% · {} / {}",
                        format_byte_size(rec.completed_bytes),
                        format_byte_size(rec.total_bytes)
                    ),
                    fraction: rec.fraction_completed(),
                    is_failed: false,
                });
            }
        }
    }
    entries
}

fn make_file_meta(path: &Path) -> (String, String, bool) {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let meta = std::fs::metadata(path).ok();
    let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
    let sz = if is_dir {
        "文件夹".to_string()
    } else {
        format_byte_size(meta.map(|m| m.len()).unwrap_or(0))
    };
    (name, sz, is_dir)
}

// MARK: - COM IDropTarget（接收拖入发送）

#[repr(C)]
struct IDataObjectRaw {
    vtbl: *const IDataObjectRawVtbl,
}

#[repr(C)]
struct IDataObjectRawVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
}

#[repr(C)]
struct IDropTargetVtbl {
    query_interface: unsafe extern "system" fn(*mut DockDropTarget, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut DockDropTarget) -> u32,
    release: unsafe extern "system" fn(*mut DockDropTarget) -> u32,
    drag_enter: unsafe extern "system" fn(*mut DockDropTarget, *mut c_void, u32, POINTL, *mut u32) -> HRESULT,
    drag_over: unsafe extern "system" fn(*mut DockDropTarget, u32, POINTL, *mut u32) -> HRESULT,
    drag_leave: unsafe extern "system" fn(*mut DockDropTarget) -> HRESULT,
    drop: unsafe extern "system" fn(*mut DockDropTarget, *mut c_void, u32, POINTL, *mut u32) -> HRESULT,
}

#[repr(C)]
struct DockDropTarget {
    vtbl: *const IDropTargetVtbl,
    ref_count: AtomicU32,
    hwnd: HWND,
    mgr: Arc<FileTransferDockManager>,
    has_files: AtomicBool,
}

static DOCK_DROP_TARGET_VTBL: IDropTargetVtbl = IDropTargetVtbl {
    query_interface: dt_qi,
    add_ref: dt_add_ref,
    release: dt_release,
    drag_enter: dt_drag_enter,
    drag_over: dt_drag_over,
    drag_leave: dt_drag_leave,
    drop: dt_drop,
};

unsafe extern "system" fn dt_qi(
    this: *mut DockDropTarget,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    let g = &*riid;
    if guid_eq(g, &IID_IUNKNOWN) || guid_eq(g, &IID_IDROPTARGET) {
        *ppv = this as *mut c_void;
        dt_add_ref(this);
        S_OK
    } else {
        *ppv = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn dt_add_ref(this: *mut DockDropTarget) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn dt_release(this: *mut DockDropTarget) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
    }
    prev - 1
}

unsafe fn point_in_send_zone(mgr: &FileTransferDockManager, hwnd: HWND, pt: POINTL) -> bool {
    let mut client_pt = POINT { x: pt.x, y: pt.y };
    let _ = ScreenToClient(hwnd, &mut client_pt);
    let mut rc: RECT = std::mem::zeroed();
    let _ = GetClientRect(hwnd, &mut rc);
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);
    let (collapsed, edge, s, has_send) = {
        let st = mgr.inner.lock().unwrap();
        (st.collapsed, st.edge, st.dpi_scale, !st.outgoing.is_empty())
    };
    if collapsed {
        return true;
    }
    let layout = compute_dock_sections(edge, w, h, s, has_send);
    layout.send_card_rect.contains(client_pt.x, client_pt.y)
}

unsafe extern "system" fn dt_drag_enter(
    this: *mut DockDropTarget,
    data_obj: *mut c_void,
    _key_state: u32,
    pt: POINTL,
    effect: *mut u32,
) -> HRESULT {
    let mgr = &(*this).mgr;
    if mgr.is_internal_drag.load(Ordering::SeqCst) {
        (*this).has_files.store(false, Ordering::SeqCst);
        if !effect.is_null() {
            *effect = DROPEFFECT_NONE;
        }
        return S_OK;
    }
    let has_files = !extract_hdrop_paths(data_obj).is_empty();
    (*this).has_files.store(has_files, Ordering::SeqCst);

    let mut was_collapsed = false;
    if has_files {
        let expanded_rect = {
            let mut st = mgr.inner.lock().unwrap();
            let c = st.collapsed;
            if c {
                was_collapsed = true;
                st.collapsed = false;
                st.drop_hovered = true;
                st.recompute_target_rect();
                Some(st.target_rect)
            } else {
                None
            }
        };
        if let Some(rc) = expanded_rect {
            // dt_drag_enter 运行在创建 HWND 的 STA 线程，立即同步重设窗口大小，
            // 确保 OLE 拖拽悬停期间立刻展开并命中完整发送区。
            let _ = SetWindowPos(
                (*this).hwnd,
                HWND_TOPMOST,
                rc.left,
                rc.top,
                rc.width(),
                rc.height(),
                SWP_NOACTIVATE,
            );
            mgr.request_immediate_refresh();
        }
    }

    let allow = has_files && (was_collapsed || point_in_send_zone(mgr, (*this).hwnd, pt));
    {
        let mut st = mgr.inner.lock().unwrap();
        st.drop_hovered = allow;
    }
    if !effect.is_null() {
        *effect = if allow { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
    }
    let _ = InvalidateRect((*this).hwnd, std::ptr::null(), 0);
    S_OK
}

unsafe extern "system" fn dt_drag_over(
    this: *mut DockDropTarget,
    _key_state: u32,
    pt: POINTL,
    effect: *mut u32,
) -> HRESULT {
    let mgr = &(*this).mgr;
    if mgr.is_internal_drag.load(Ordering::SeqCst) || !(*this).has_files.load(Ordering::SeqCst) {
        if !effect.is_null() {
            *effect = DROPEFFECT_NONE;
        }
        return S_OK;
    }
    let allow = point_in_send_zone(mgr, (*this).hwnd, pt);
    let changed = {
        let mut st = mgr.inner.lock().unwrap();
        let prev = st.drop_hovered;
        st.drop_hovered = allow;
        prev != allow
    };
    if !effect.is_null() {
        *effect = if allow { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
    }
    if changed {
        let _ = InvalidateRect((*this).hwnd, std::ptr::null(), 0);
    }
    S_OK
}

unsafe extern "system" fn dt_drag_leave(this: *mut DockDropTarget) -> HRESULT {
    let mgr = &(*this).mgr;
    (*this).has_files.store(false, Ordering::SeqCst);
    {
        let mut st = mgr.inner.lock().unwrap();
        st.drop_hovered = false;
    }
    let _ = InvalidateRect((*this).hwnd, std::ptr::null(), 0);
    S_OK
}

unsafe extern "system" fn dt_drop(
    this: *mut DockDropTarget,
    data_obj: *mut c_void,
    _key_state: u32,
    pt: POINTL,
    effect: *mut u32,
) -> HRESULT {
    let mgr = &(*this).mgr;
    (*this).has_files.store(false, Ordering::SeqCst);
    {
        let mut st = mgr.inner.lock().unwrap();
        st.drop_hovered = false;
    }
    let _ = InvalidateRect((*this).hwnd, std::ptr::null(), 0);

    if mgr.is_internal_drag.load(Ordering::SeqCst) || !point_in_send_zone(mgr, (*this).hwnd, pt) {
        if !effect.is_null() {
            *effect = DROPEFFECT_NONE;
        }
        return S_OK;
    }

    let paths = extract_hdrop_paths(data_obj);
    if paths.is_empty() {
        if !effect.is_null() {
            *effect = DROPEFFECT_NONE;
        }
        return S_OK;
    }
    if !effect.is_null() {
        *effect = DROPEFFECT_COPY;
    }
    mgr.observer.on_drop_files(paths);
    S_OK
}

unsafe fn extract_hdrop_paths(data_obj: *mut c_void) -> Vec<PathBuf> {
    if data_obj.is_null() {
        return Vec::new();
    }
    let raw = &*(data_obj as *const IDataObjectRaw);
    let fmt = FORMATETC {
        cfFormat: CF_HDROP,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL as u32,
    };
    let mut medium: STGMEDIUM = std::mem::zeroed();
    if ((*raw.vtbl).get_data)(data_obj, &fmt, &mut medium) < 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    if medium.tymed == TYMED_HGLOBAL as u32 {
        let hglobal = medium.u.hGlobal as HGLOBAL;
        if !hglobal.is_null() {
            let hdrop = hglobal as HDROP;
            let count = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
                if len > 0 {
                    let mut buf = vec![0u16; len as usize + 1];
                    let copied = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
                    if copied > 0 {
                        out.push(PathBuf::from(std::ffi::OsString::from_wide(&buf[..copied as usize])));
                    }
                }
            }
        }
    }
    ReleaseStgMedium(&mut medium);
    out
}

// MARK: - COM IDataObject + IDropSource + IEnumFORMATETC（拖出接收文件）

#[repr(C)]
struct IEnumFormatEtcVtbl {
    query_interface: unsafe extern "system" fn(*mut DockFormatEnum, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut DockFormatEnum) -> u32,
    release: unsafe extern "system" fn(*mut DockFormatEnum) -> u32,
    next: unsafe extern "system" fn(*mut DockFormatEnum, u32, *mut FORMATETC, *mut u32) -> HRESULT,
    skip: unsafe extern "system" fn(*mut DockFormatEnum, u32) -> HRESULT,
    reset: unsafe extern "system" fn(*mut DockFormatEnum) -> HRESULT,
    clone: unsafe extern "system" fn(*mut DockFormatEnum, *mut *mut DockFormatEnum) -> HRESULT,
}

#[repr(C)]
struct DockFormatEnum {
    vtbl: *const IEnumFormatEtcVtbl,
    ref_count: AtomicU32,
    index: Mutex<usize>,
}

static DOCK_ENUM_VTBL: IEnumFormatEtcVtbl = IEnumFormatEtcVtbl {
    query_interface: enum_qi,
    add_ref: enum_add_ref,
    release: enum_release,
    next: enum_next,
    skip: enum_skip,
    reset: enum_reset,
    clone: enum_clone,
};

unsafe extern "system" fn enum_qi(this: *mut DockFormatEnum, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    let g = &*riid;
    if guid_eq(g, &IID_IUNKNOWN) || guid_eq(g, &IID_IENUMFORMATETC) {
        *ppv = this as *mut c_void;
        enum_add_ref(this);
        S_OK
    } else {
        *ppv = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn enum_add_ref(this: *mut DockFormatEnum) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn enum_release(this: *mut DockFormatEnum) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
    }
    prev - 1
}

unsafe extern "system" fn enum_next(this: *mut DockFormatEnum, celt: u32, rgelt: *mut FORMATETC, pcelt_fetched: *mut u32) -> HRESULT {
    if rgelt.is_null() { return E_INVALIDARG; }
    let mut idx = (*this).index.lock().unwrap();
    if *idx == 0 && celt >= 1 {
        *rgelt = FORMATETC {
            cfFormat: CF_HDROP,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL as u32,
        };
        *idx = 1;
        if !pcelt_fetched.is_null() { *pcelt_fetched = 1; }
        if celt == 1 { S_OK } else { S_FALSE }
    } else {
        if !pcelt_fetched.is_null() { *pcelt_fetched = 0; }
        S_FALSE
    }
}

unsafe extern "system" fn enum_skip(this: *mut DockFormatEnum, celt: u32) -> HRESULT {
    let mut idx = (*this).index.lock().unwrap();
    if *idx == 0 && celt <= 1 {
        *idx = celt as usize;
        S_OK
    } else {
        *idx = 1;
        S_FALSE
    }
}

unsafe extern "system" fn enum_reset(this: *mut DockFormatEnum) -> HRESULT {
    *(*this).index.lock().unwrap() = 0;
    S_OK
}

unsafe extern "system" fn enum_clone(this: *mut DockFormatEnum, pp: *mut *mut DockFormatEnum) -> HRESULT {
    if pp.is_null() { return E_POINTER; }
    let cur = *(*this).index.lock().unwrap();
    *pp = Box::into_raw(Box::new(DockFormatEnum {
        vtbl: &DOCK_ENUM_VTBL,
        ref_count: AtomicU32::new(1),
        index: Mutex::new(cur),
    }));
    S_OK
}

#[repr(C)]
struct IDataObjectVtbl {
    query_interface: unsafe extern "system" fn(*mut DockDataObject, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut DockDataObject) -> u32,
    release: unsafe extern "system" fn(*mut DockDataObject) -> u32,
    get_data: unsafe extern "system" fn(*mut DockDataObject, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    get_data_here: unsafe extern "system" fn(*mut DockDataObject, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    query_get_data: unsafe extern "system" fn(*mut DockDataObject, *const FORMATETC) -> HRESULT,
    get_canonical_format_etc: unsafe extern "system" fn(*mut DockDataObject, *const FORMATETC, *mut FORMATETC) -> HRESULT,
    set_data: unsafe extern "system" fn(*mut DockDataObject, *const FORMATETC, *const STGMEDIUM, i32) -> HRESULT,
    enum_format_etc: unsafe extern "system" fn(*mut DockDataObject, u32, *mut *mut DockFormatEnum) -> HRESULT,
    d_advise: unsafe extern "system" fn(*mut DockDataObject, *const FORMATETC, u32, *mut c_void, *mut u32) -> HRESULT,
    d_unadvise: unsafe extern "system" fn(*mut DockDataObject, u32) -> HRESULT,
    enum_d_advise: unsafe extern "system" fn(*mut DockDataObject, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct DockDataObject {
    vtbl: *const IDataObjectVtbl,
    ref_count: AtomicU32,
    paths: Vec<PathBuf>,
}

static DOCK_DATA_OBJECT_VTBL: IDataObjectVtbl = IDataObjectVtbl {
    query_interface: do_qi,
    add_ref: do_add_ref,
    release: do_release,
    get_data: do_get_data,
    get_data_here: do_get_data_here,
    query_get_data: do_query_get_data,
    get_canonical_format_etc: do_get_canonical,
    set_data: do_set_data,
    enum_format_etc: do_enum_format_etc,
    d_advise: do_d_advise,
    d_unadvise: do_d_unadvise,
    enum_d_advise: do_enum_d_advise,
};

fn is_hdrop_format(fmt: &FORMATETC) -> bool {
    fmt.cfFormat == CF_HDROP
        && (fmt.dwAspect & DVASPECT_CONTENT) != 0
        && (fmt.tymed & TYMED_HGLOBAL as u32) != 0
}

unsafe fn build_hdrop_hglobal(paths: &[PathBuf]) -> Option<HGLOBAL> {
    if paths.is_empty() { return None; }
    let header_size = std::mem::size_of::<DROPFILES>();
    let mut wide_paths: Vec<u16> = Vec::new();
    for p in paths {
        wide_paths.extend(p.as_os_str().encode_wide());
        wide_paths.push(0);
    }
    wide_paths.push(0);
    let hmem = GlobalAlloc(GMEM_MOVEABLE, header_size + wide_paths.len() * 2);
    if hmem.is_null() { return None; }
    let ptr = GlobalLock(hmem) as *mut u8;
    if ptr.is_null() {
        let _ = GlobalFree(hmem);
        return None;
    }
    let df = DROPFILES {
        pFiles: header_size as u32,
        pt: POINT { x: 0, y: 0 },
        fNC: 0,
        fWide: 1,
    };
    std::ptr::copy_nonoverlapping(&df as *const DROPFILES as *const u8, ptr, header_size);
    std::ptr::copy_nonoverlapping(wide_paths.as_ptr() as *const u8, ptr.add(header_size), wide_paths.len() * 2);
    let _ = GlobalUnlock(hmem);
    Some(hmem)
}

unsafe extern "system" fn do_qi(this: *mut DockDataObject, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    let g = &*riid;
    if guid_eq(g, &IID_IUNKNOWN) || guid_eq(g, &IID_IDATAOBJECT) {
        *ppv = this as *mut c_void;
        do_add_ref(this);
        S_OK
    } else {
        *ppv = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn do_add_ref(this: *mut DockDataObject) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn do_release(this: *mut DockDataObject) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
    }
    prev - 1
}

unsafe extern "system" fn do_get_data(this: *mut DockDataObject, pformatetc: *const FORMATETC, pmedium: *mut STGMEDIUM) -> HRESULT {
    if pformatetc.is_null() || pmedium.is_null() { return E_INVALIDARG; }
    if !is_hdrop_format(&*pformatetc) { return DV_E_FORMATETC; }
    let Some(hmem) = build_hdrop_hglobal(&(*this).paths) else { return E_OUTOFMEMORY; };
    (*pmedium).tymed = TYMED_HGLOBAL as u32;
    (*pmedium).u.hGlobal = hmem;
    (*pmedium).pUnkForRelease = std::ptr::null_mut();
    S_OK
}

unsafe extern "system" fn do_get_data_here(_: *mut DockDataObject, _: *const FORMATETC, _: *mut STGMEDIUM) -> HRESULT { E_NOTIMPL }
unsafe extern "system" fn do_query_get_data(_: *mut DockDataObject, pformatetc: *const FORMATETC) -> HRESULT {
    if pformatetc.is_null() { return E_INVALIDARG; }
    if is_hdrop_format(&*pformatetc) { S_OK } else { DV_E_FORMATETC }
}
unsafe extern "system" fn do_get_canonical(_: *mut DockDataObject, _: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
    if !out.is_null() { (*out).ptd = std::ptr::null_mut(); }
    0x0004_0130
}
unsafe extern "system" fn do_set_data(_: *mut DockDataObject, _: *const FORMATETC, _: *const STGMEDIUM, _: i32) -> HRESULT { E_NOTIMPL }
unsafe extern "system" fn do_enum_format_etc(_: *mut DockDataObject, dw_dir: u32, ppenum: *mut *mut DockFormatEnum) -> HRESULT {
    if ppenum.is_null() { return E_POINTER; }
    if dw_dir != DATADIR_GET {
        *ppenum = std::ptr::null_mut();
        return E_NOTIMPL;
    }
    *ppenum = Box::into_raw(Box::new(DockFormatEnum {
        vtbl: &DOCK_ENUM_VTBL,
        ref_count: AtomicU32::new(1),
        index: Mutex::new(0),
    }));
    S_OK
}
unsafe extern "system" fn do_d_advise(_: *mut DockDataObject, _: *const FORMATETC, _: u32, _: *mut c_void, _: *mut u32) -> HRESULT { OLE_E_ADVISENOTSUPPORTED }
unsafe extern "system" fn do_d_unadvise(_: *mut DockDataObject, _: u32) -> HRESULT { OLE_E_ADVISENOTSUPPORTED }
unsafe extern "system" fn do_enum_d_advise(_: *mut DockDataObject, _: *mut *mut c_void) -> HRESULT { OLE_E_ADVISENOTSUPPORTED }

#[repr(C)]
struct IDropSourceVtbl {
    query_interface: unsafe extern "system" fn(*mut DockDropSource, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut DockDropSource) -> u32,
    release: unsafe extern "system" fn(*mut DockDropSource) -> u32,
    query_continue_drag: unsafe extern "system" fn(*mut DockDropSource, i32, u32) -> HRESULT,
    give_feedback: unsafe extern "system" fn(*mut DockDropSource, u32) -> HRESULT,
}

#[repr(C)]
struct DockDropSource {
    vtbl: *const IDropSourceVtbl,
    ref_count: AtomicU32,
}

static DOCK_DROP_SOURCE_VTBL: IDropSourceVtbl = IDropSourceVtbl {
    query_interface: ds_qi,
    add_ref: ds_add_ref,
    release: ds_release,
    query_continue_drag: ds_query_continue,
    give_feedback: ds_give_feedback,
};

unsafe extern "system" fn ds_qi(this: *mut DockDropSource, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    let g = &*riid;
    if guid_eq(g, &IID_IUNKNOWN) || guid_eq(g, &IID_IDROPSOURCE) {
        *ppv = this as *mut c_void;
        ds_add_ref(this);
        S_OK
    } else {
        *ppv = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn ds_add_ref(this: *mut DockDropSource) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "system" fn ds_release(this: *mut DockDropSource) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
    }
    prev - 1
}
unsafe extern "system" fn ds_query_continue(_: *mut DockDropSource, f_esc: i32, key_state: u32) -> HRESULT {
    if f_esc != 0 {
        DRAGDROP_S_CANCEL
    } else if (key_state & MK_LBUTTON) == 0 {
        DRAGDROP_S_DROP
    } else {
        S_OK
    }
}
unsafe extern "system" fn ds_give_feedback(_: *mut DockDropSource, _: u32) -> HRESULT {
    DRAGDROP_S_USEDEFAULTCURSORS
}

// MARK: - 窗口创建与事件交互

unsafe fn create_dock_window(
    hmod: windows_sys::Win32::Foundation::HMODULE,
    mgr: Arc<FileTransferDockManager>,
) -> (HWND, *mut DockDropTarget) {
    let cls_name: Vec<u16> = "MagicKVMTransferDockWnd\0".encode_utf16().collect();
    let ptr = Arc::into_raw(mgr.clone()) as isize;

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let user_ptr = GetWindowLongPtrW(hwnd, -21) as *const FileTransferDockManager;
        match msg {
            WM_LBUTTONDOWN if !user_ptr.is_null() => {
                let mgr = &*user_ptr;
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let mut rc: RECT = std::mem::zeroed();
                let _ = GetClientRect(hwnd, &mut rc);
                let w = (rc.right - rc.left).max(1);
                let h = (rc.bottom - rc.top).max(1);

                enum ClickAction {
                    None,
                    ToggleCollapse,
                    ExitMode,
                    PickFiles,
                    OpenDropDir,
                    ClearCompleted,
                    RevealExplorer(PathBuf),
                    PrepareDrag,
                }

                let act = {
                    let mut st = mgr.inner.lock().unwrap();
                    if st.collapsed {
                        st.collapsed = false;
                        st.recompute_target_rect();
                        ClickAction::ToggleCollapse
                    } else {
                        let layout = compute_dock_sections(
                            st.edge,
                            w,
                            h,
                            st.dpi_scale,
                            !st.outgoing.is_empty(),
                        );
                        if layout.close_btn_rect.contains(x, y) {
                            ClickAction::ExitMode
                        } else if layout.collapse_btn_rect.contains(x, y) {
                            st.collapsed = true;
                            st.recompute_target_rect();
                            ClickAction::ToggleCollapse
                        } else if layout.send_pick_btn_rect.contains(x, y) {
                            ClickAction::PickFiles
                        } else if layout.recv_open_btn_rect.contains(x, y) {
                            ClickAction::OpenDropDir
                        } else if layout.recv_clear_btn_rect.contains(x, y) {
                            ClickAction::ClearCompleted
                        } else if layout.recv_list_rect.contains(x, y) {
                            let row_h = (36.0 * st.dpi_scale).round() as i32;
                            let rel_y = (y - layout.recv_list_rect.top).max(0);
                            let vis_idx = (rel_y / row_h.max(1)) as usize;
                            let actual_idx = st.recv_scroll + vis_idx;
                            let rev_w = (22.0 * st.dpi_scale).round() as i32;
                            let in_reveal = x >= layout.recv_list_rect.right - rev_w;
                            match st.incoming_entries.get(actual_idx).cloned() {
                                Some(RecvDisplayEntry::BatchDragAll { paths, .. }) => {
                                    if in_reveal {
                                        paths.first().cloned().map(ClickAction::RevealExplorer).unwrap_or(ClickAction::None)
                                    } else {
                                        st.drag_down_pos = Some((x, y));
                                        st.drag_paths = paths;
                                        ClickAction::PrepareDrag
                                    }
                                }
                                Some(RecvDisplayEntry::FileDragItem { path, .. }) => {
                                    if in_reveal {
                                        ClickAction::RevealExplorer(path)
                                    } else {
                                        st.drag_down_pos = Some((x, y));
                                        st.drag_paths = vec![path];
                                        ClickAction::PrepareDrag
                                    }
                                }
                                _ => ClickAction::None,
                            }
                        } else {
                            ClickAction::None
                        }
                    }
                };

                match act {
                    ClickAction::ToggleCollapse => mgr.request_immediate_refresh(),
                    ClickAction::ExitMode => mgr.observer.on_exit_mode(),
                    ClickAction::PickFiles => mgr.observer.on_pick_files(),
                    ClickAction::OpenDropDir => mgr.observer.on_open_drop_dir(),
                    ClickAction::ClearCompleted => mgr.observer.on_clear_completed(),
                    ClickAction::RevealExplorer(path) => open_explorer_selecting(&path),
                    ClickAction::PrepareDrag => {
                        SetCapture(hwnd);
                    }
                    ClickAction::None => {}
                }
                return 0;
            }
            WM_MOUSEMOVE if !user_ptr.is_null() => {
                let mgr = &*user_ptr;
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let mut rc: RECT = std::mem::zeroed();
                let _ = GetClientRect(hwnd, &mut rc);
                let w = (rc.right - rc.left).max(1);
                let h = (rc.bottom - rc.top).max(1);

                let (drag_paths, need_repaint, need_track) = {
                    let mut st = mgr.inner.lock().unwrap();
                    let need_track = !st.mouse_tracked;
                    st.mouse_tracked = true;
                    if let Some((ox, oy)) = st.drag_down_pos {
                        if ((x - ox).abs() >= 4 || (y - oy).abs() >= 4) && !st.drag_paths.is_empty() {
                            st.drag_down_pos = None;
                            let paths = std::mem::take(&mut st.drag_paths);
                            (Some(paths), false, need_track)
                        } else {
                            (None, false, need_track)
                        }
                    } else if !st.collapsed {
                        let layout = compute_dock_sections(
                            st.edge,
                            w,
                            h,
                            st.dpi_scale,
                            !st.outgoing.is_empty(),
                        );
                        let mut new_row = None;
                        let mut new_rev = None;
                        if layout.recv_list_rect.contains(x, y) {
                            let row_h = (36.0 * st.dpi_scale).round() as i32;
                            let rel_y = (y - layout.recv_list_rect.top).max(0);
                            let idx = st.recv_scroll + (rel_y / row_h.max(1)) as usize;
                            if idx < st.incoming_entries.len() {
                                new_row = Some(idx);
                                let rev_w = (22.0 * st.dpi_scale).round() as i32;
                                if x >= layout.recv_list_rect.right - rev_w {
                                    new_rev = Some(idx);
                                }
                            }
                        }
                        let changed = new_row != st.hovered_recv_row || new_rev != st.hovered_recv_reveal;
                        st.hovered_recv_row = new_row;
                        st.hovered_recv_reveal = new_rev;
                        (None, changed, need_track)
                    } else {
                        (None, false, need_track)
                    }
                };

                if need_track {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }

                if let Some(paths) = drag_paths {
                    let _ = ReleaseCapture();
                    mgr.execute_recv_ole_drag(paths);
                } else if need_repaint {
                    let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                return 0;
            }
            WM_MOUSELEAVE if !user_ptr.is_null() => {
                let mgr = &*user_ptr;
                let mut st = mgr.inner.lock().unwrap();
                st.mouse_tracked = false;
                let had = st.hovered_recv_row.is_some() || st.hovered_recv_reveal.is_some();
                st.hovered_recv_row = None;
                st.hovered_recv_reveal = None;
                drop(st);
                if had {
                    let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                return 0;
            }
            WM_LBUTTONUP if !user_ptr.is_null() => {
                let mgr = &*user_ptr;
                let mut st = mgr.inner.lock().unwrap();
                st.drag_down_pos = None;
                st.drag_paths.clear();
                drop(st);
                let _ = ReleaseCapture();
                return 0;
            }
            WM_MOUSEWHEEL if !user_ptr.is_null() => {
                let mgr = &*user_ptr;
                let delta = ((wparam >> 16) as i16) as i32;
                let mut pt = POINT {
                    x: (lparam as i16) as i32,
                    y: ((lparam >> 16) as i16) as i32,
                };
                let _ = ScreenToClient(hwnd, &mut pt);
                let mut rc: RECT = std::mem::zeroed();
                let _ = GetClientRect(hwnd, &mut rc);
                let w = (rc.right - rc.left).max(1);
                let h = (rc.bottom - rc.top).max(1);

                let changed = {
                    let mut st = mgr.inner.lock().unwrap();
                    if st.collapsed {
                        false
                    } else {
                        let layout = compute_dock_sections(
                            st.edge,
                            w,
                            h,
                            st.dpi_scale,
                            !st.outgoing.is_empty(),
                        );
                        if layout.send_card_rect.contains(pt.x, pt.y) {
                            let max_off = st.outgoing.len().saturating_sub(2);
                            let next = if delta > 0 {
                                st.send_scroll.saturating_sub(1)
                            } else {
                                (st.send_scroll + 1).min(max_off)
                            };
                            let c = next != st.send_scroll;
                            st.send_scroll = next;
                            c
                        } else if layout.recv_card_rect.contains(pt.x, pt.y) {
                            let max_off = st.incoming_entries.len().saturating_sub(2);
                            let next = if delta > 0 {
                                st.recv_scroll.saturating_sub(1)
                            } else {
                                (st.recv_scroll + 1).min(max_off)
                            };
                            let c = next != st.recv_scroll;
                            st.recv_scroll = next;
                            c
                        } else {
                            false
                        }
                    }
                };
                if changed {
                    let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                return 0;
            }
            WM_PAINT => {
                paint_dock(hwnd, user_ptr);
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hmod,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: cls_name.as_ptr(),
    };
    RegisterClassW(&wc);

    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
        cls_name.as_ptr(),
        cls_name.as_ptr(),
        WS_POPUP,
        0,
        0,
        276,
        420,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hmod,
        std::ptr::null(),
    );

    let mut drop_ptr = std::ptr::null_mut();
    if !hwnd.is_null() {
        SetWindowLongPtrW(hwnd, -21, ptr);
        let _ = SetLayeredWindowAttributes(hwnd, 0, 245, LWA_ALPHA);
        let com_target = Box::new(DockDropTarget {
            vtbl: &DOCK_DROP_TARGET_VTBL,
            ref_count: AtomicU32::new(1),
            hwnd,
            mgr,
            has_files: AtomicBool::new(false),
        });
        drop_ptr = Box::into_raw(com_target);
        let _ = RegisterDragDrop(hwnd, drop_ptr as *mut _);
    } else {
        drop(Arc::from_raw(ptr as *const FileTransferDockManager));
    }
    (hwnd, drop_ptr)
}

unsafe fn open_explorer_selecting(path: &Path) {
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let exe: Vec<u16> = "explorer.exe\0".encode_utf16().collect();
    let arg_str = format!("/select,\"{}\"", path.to_string_lossy());
    let mut arg: Vec<u16> = arg_str.encode_utf16().collect();
    arg.push(0);
    let _ = ShellExecuteW(
        std::ptr::null_mut(),
        op.as_ptr(),
        exe.as_ptr(),
        arg.as_ptr(),
        std::ptr::null(),
        SW_SHOWNORMAL,
    );
}

// MARK: - 矢量自绘与 ClearType 文本

struct TextItem {
    text: String,
    rect: RECT,
    rgb: u32,
    bold: bool,
    small: bool,
    flags: u32,
}

unsafe fn paint_dock(hwnd: HWND, user_ptr: *const FileTransferDockManager) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    let _ = GetClientRect(hwnd, &mut rc);
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);

    let snap = if !user_ptr.is_null() {
        let st = (&*user_ptr).inner.lock().unwrap();
        Some((
            st.collapsed,
            st.edge,
            st.peer_name.clone(),
            st.peer_platform,
            st.dpi_scale,
            st.outgoing.clone(),
            st.incoming_entries.clone(),
            st.send_scroll,
            st.recv_scroll,
            st.drop_hovered,
            st.hovered_recv_row,
            st.hovered_recv_reveal,
        ))
    } else {
        None
    };

    let Some((
        collapsed,
        edge,
        peer_name,
        peer_platform,
        s,
        outgoing,
        incoming_entries,
        send_scroll,
        recv_scroll,
        drop_hovered,
        hovered_recv_row,
        hovered_recv_reveal,
    )) = snap
    else {
        EndPaint(hwnd, &mut ps);
        return;
    };

    let mem_dc = CreateCompatibleDC(hdc);
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbm = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if hbm.is_null() || bits.is_null() {
        DeleteDC(mem_dc);
        EndPaint(hwnd, &mut ps);
        return;
    }
    let old_bm = SelectObject(mem_dc, hbm as HGDIOBJ);

    let mut canvas = PixelCanvas::new(w, h);
    canvas.clear(0x161922);

    let mut texts: Vec<TextItem> = Vec::with_capacity(48);

    if collapsed {
        canvas.fill_rrect(0.0, 0.0, w as f32, h as f32, 14.0 * s, 0x1D212B, 1.0);
        let collapsed_flags = match edge {
            ScreenEdge::Top | ScreenEdge::Bottom => {
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX
            }
            ScreenEdge::Left | ScreenEdge::Right => {
                DT_CENTER | DT_VCENTER | DT_WORDBREAK | DT_NOPREFIX
            }
        };
        texts.push(TextItem {
            text: format!("⇄ {peer_name}"),
            rect: RECT { left: 4, top: 4, right: w - 4, bottom: h - 4 },
            rgb: 0xF2F5FA,
            bold: true,
            small: true,
            flags: collapsed_flags,
        });
    } else {
        let layout = compute_dock_sections(edge, w, h, s, !outgoing.is_empty());
        paint_dock_header(
            &mut canvas,
            &mut texts,
            &layout,
            edge,
            &peer_name,
            peer_platform,
            s,
        );
        paint_send_section(
            &mut canvas,
            &mut texts,
            &layout,
            &peer_name,
            &outgoing,
            send_scroll,
            drop_hovered,
            s,
        );
        paint_dock_zone_divider(&mut canvas, &layout, s);
        paint_recv_section(
            &mut canvas,
            &mut texts,
            &layout,
            &incoming_entries,
            recv_scroll,
            hovered_recv_row,
            hovered_recv_reveal,
            s,
        );
        mask_outer_rounded_corners(&mut canvas, 14.0 * s, 0x161922);
    }

    canvas.stroke_rrect(
        0.5,
        0.5,
        w as f32 - 1.0,
        h as f32 - 1.0,
        14.0 * s,
        (1.0 * s).max(1.0),
        0xFFFFFF,
        0.18,
    );

    let dst = std::slice::from_raw_parts_mut(bits as *mut u8, canvas.bgra.len());
    dst.copy_from_slice(&canvas.bgra);

    let font_face: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
    let mk_font = |pt: f32, weight: i32| -> HFONT {
        CreateFontW(
            -(pt * s).round() as i32,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            font_face.as_ptr(),
        )
    };
    let f_bold = mk_font(12.0, 600);
    let f_reg = mk_font(11.5, 400);
    let f_small = mk_font(10.0, 500);
    let f_small_b = mk_font(10.0, 600);

    SetBkMode(mem_dc, TRANSPARENT as i32);
    for t in &texts {
        let font = match (t.small, t.bold) {
            (true, true) => f_small_b,
            (true, false) => f_small,
            (false, true) => f_bold,
            (false, false) => f_reg,
        };
        let old_f = SelectObject(mem_dc, font as HGDIOBJ);
        SetTextColor(mem_dc, rgb_to_colorref(t.rgb));
        let mut r = t.rect;
        if (t.flags & DT_WORDBREAK) != 0
            && (t.flags & DT_VCENTER) != 0
            && (t.flags & DT_SINGLELINE) == 0
        {
            let mut calc = r;
            let text_h = crate::win32::draw_text_w_safe(
                mem_dc,
                &t.text,
                &mut calc,
                (t.flags & !DT_VCENTER) | DT_CALCRECT,
            );
            let box_h = (r.bottom - r.top).max(0);
            if text_h > 0 && text_h < box_h {
                r.top += (box_h - text_h) / 2;
            }
            crate::win32::draw_text_w_safe(mem_dc, &t.text, &mut r, t.flags & !DT_VCENTER);
        } else {
            crate::win32::draw_text_w_safe(mem_dc, &t.text, &mut r, t.flags);
        }
        SelectObject(mem_dc, old_f);
    }

    let _ = GdiFlush();
    BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);

    let _ = DeleteObject(f_bold as _);
    let _ = DeleteObject(f_reg as _);
    let _ = DeleteObject(f_small as _);
    let _ = DeleteObject(f_small_b as _);
    SelectObject(mem_dc, old_bm);
    let _ = DeleteObject(hbm as _);
    DeleteDC(mem_dc);
    EndPaint(hwnd, &mut ps);
}

fn mask_outer_rounded_corners(canvas: &mut PixelCanvas, radius: f32, bg_rgb: u32) {
    let w = canvas.width as f32;
    let h = canvas.height as f32;
    let r = radius.min(w * 0.5).min(h * 0.5).max(1.0);
    let bg_b = (bg_rgb & 0xFF) as u8;
    let bg_g = ((bg_rgb >> 8) & 0xFF) as u8;
    let bg_r = ((bg_rgb >> 16) & 0xFF) as u8;
    let r_ceil = r.ceil() as i32 + 1;
    let cx = w * 0.5;
    let cy = h * 0.5;
    let bx = w * 0.5 - r;
    let by = h * 0.5 - r;

    for py in 0..canvas.height {
        if py >= r_ceil && py <= canvas.height - r_ceil {
            continue;
        }
        let dy = (py as f32 + 0.5 - cy).abs() - by;
        for px in 0..canvas.width {
            if px >= r_ceil && px <= canvas.width - r_ceil {
                continue;
            }
            let dx = (px as f32 + 0.5 - cx).abs() - bx;
            let sd = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
            if sd > 0.5 {
                let idx = ((py as usize) * (canvas.width as usize) + (px as usize)) * 4;
                canvas.bgra[idx] = bg_b;
                canvas.bgra[idx + 1] = bg_g;
                canvas.bgra[idx + 2] = bg_r;
                canvas.bgra[idx + 3] = 255;
            } else if sd > -0.5 {
                let t = (sd + 0.5).clamp(0.0, 1.0);
                canvas.blend_pixel(px, py, bg_r, bg_g, bg_b, t);
            }
        }
    }
}

fn paint_dock_zone_divider(canvas: &mut PixelCanvas, layout: &DockSectionsLayout, s: f32) {
    if layout.is_horizontal_split {
        let x = layout.send_card_rect.right as f32;
        let top = layout.send_card_rect.top as f32;
        let bot = layout.send_card_rect.bottom as f32;
        canvas.draw_line_aa(x, top, x, bot, 1.0, 0x000000, 0.35);
        canvas.draw_line_aa(x + 1.0 * s.min(1.5), top, x + 1.0 * s.min(1.5), bot, 1.0, 0xFFFFFF, 0.14);
    } else {
        let y = layout.send_card_rect.bottom as f32;
        let left = layout.send_card_rect.left as f32;
        let right = layout.send_card_rect.right as f32;
        canvas.draw_line_aa(left, y, right, y, 1.0, 0x000000, 0.35);
        canvas.draw_line_aa(left, y + 1.0 * s.min(1.5), right, y + 1.0 * s.min(1.5), 1.0, 0xFFFFFF, 0.14);
    }
}

fn paint_dock_header(
    canvas: &mut PixelCanvas,
    texts: &mut Vec<TextItem>,
    layout: &DockSectionsLayout,
    edge: ScreenEdge,
    peer_name: &str,
    peer_platform: PeerPlatform,
    s: f32,
) {
    let hdr = layout.header_rect;
    canvas.fill_rrect(0.0, 0.0, hdr.width() as f32, hdr.height() as f32 + 1.0, 0.0, 0x141822, 1.0);
    let cy = hdr.height() as f32 * 0.5;
    canvas.fill_circle(14.0 * s, cy, 3.5 * s, 0x34D399, 1.0);

    let arrow = match edge {
        ScreenEdge::Left => "←",
        ScreenEdge::Right => "→",
        ScreenEdge::Top => "↑",
        ScreenEdge::Bottom => "↓",
    };
    let plat_tag = if peer_platform == PeerPlatform::Windows {
        "Win"
    } else {
        "Mac"
    };
    texts.push(TextItem {
        text: format!("⇄ {arrow} {peer_name} · {plat_tag}"),
        rect: RECT {
            left: (24.0 * s).round() as i32,
            top: 0,
            right: layout.collapse_btn_rect.left - (6.0 * s).round() as i32,
            bottom: hdr.bottom,
        },
        rgb: 0xF2F5FA,
        bold: true,
        small: false,
        flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    });

    // 折叠与退出按钮
    for (btn_rc, label) in [(layout.collapse_btn_rect, "–"), (layout.close_btn_rect, "×")] {
        canvas.fill_rrect(
            btn_rc.left as f32,
            btn_rc.top as f32,
            btn_rc.width() as f32,
            btn_rc.height() as f32,
            6.0 * s,
            0xFFFFFF,
            0.08,
        );
        texts.push(TextItem {
            text: label.to_string(),
            rect: RECT {
                left: btn_rc.left,
                top: btn_rc.top,
                right: btn_rc.right,
                bottom: btn_rc.bottom,
            },
            rgb: 0x9CA3AF,
            bold: true,
            small: false,
            flags: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        });
    }

    canvas.draw_line_aa(
        0.0,
        hdr.bottom as f32,
        hdr.right as f32,
        hdr.bottom as f32,
        1.0,
        0xFFFFFF,
        0.12,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_send_section(
    canvas: &mut PixelCanvas,
    texts: &mut Vec<TextItem>,
    layout: &DockSectionsLayout,
    peer_name: &str,
    outgoing: &[TransferProgressRecord],
    send_scroll: usize,
    drop_hovered: bool,
    s: f32,
) {
    let zone = layout.send_card_rect;
    // 通透冷调蓝渐变底色，铺满整个分区（彻底去除内外嵌套框）
    let (top_rgb, bot_rgb) = if drop_hovered {
        (0x1F3D6B, 0x1B2D4D)
    } else {
        (0x1B2B45, 0x182030)
    };
    canvas.fill_rrect_vgrad(
        zone.left as f32,
        zone.top as f32,
        zone.width() as f32,
        zone.height() as f32,
        0.0,
        top_rgb,
        bot_rgb,
        1.0,
    );
    if drop_hovered {
        canvas.stroke_rrect(
            zone.left as f32 + 1.0,
            zone.top as f32 + 1.0,
            zone.width() as f32 - 2.0,
            zone.height() as f32 - 2.0,
            2.0,
            2.0 * s,
            0x3B82F6,
            0.85,
        );
    }
    // 左侧 2.5px 主题蓝指示条
    canvas.fill_rrect(
        zone.left as f32,
        zone.top as f32,
        2.5 * s,
        zone.height() as f32,
        0.0,
        0x3B82F6,
        0.85,
    );

    texts.push(TextItem {
        text: "↑ 我方发送".into(),
        rect: RECT {
            left: zone.left + (14.0 * s).round() as i32,
            top: zone.top + (10.0 * s).round() as i32,
            right: layout.send_pick_btn_rect.left - (8.0 * s).round() as i32,
            bottom: zone.top + (31.0 * s).round() as i32,
        },
        rgb: 0x60A5FA,
        bold: true,
        small: true,
        flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    });

    let pbtn = layout.send_pick_btn_rect;
    canvas.fill_rrect(
        pbtn.left as f32,
        pbtn.top as f32,
        pbtn.width() as f32,
        pbtn.height() as f32,
        (pbtn.height() as f32) * 0.5,
        0x3B82F6,
        0.24,
    );
    texts.push(TextItem {
        text: "+ 选择".into(),
        rect: RECT {
            left: pbtn.left,
            top: pbtn.top,
            right: pbtn.right,
            bottom: pbtn.bottom,
        },
        rgb: 0x93C5FD,
        bold: true,
        small: true,
        flags: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    });

    let drop_rc = layout.send_drop_rect;
    if outgoing.is_empty() {
        // 空态：柔和圆形蓝光晕 + 矢量上传箭头，无虚线框
        let cx = (drop_rc.left + drop_rc.right) as f32 * 0.5;
        let cy = (drop_rc.top + drop_rc.bottom) as f32 * 0.5 - 16.0 * s;
        canvas.fill_circle(
            cx,
            cy,
            18.0 * s,
            0x3B82F6,
            if drop_hovered { 0.34 } else { 0.18 },
        );
        let arrow_col = if drop_hovered { 0xFFFFFF } else { 0x7AB8FF };
        let lw = (1.8 * s).max(1.4);
        canvas.draw_line_aa(cx, cy + 5.5 * s, cx, cy - 6.0 * s, lw, arrow_col, 1.0);
        canvas.draw_line_aa(cx - 5.0 * s, cy - 1.0 * s, cx, cy - 6.0 * s, lw, arrow_col, 1.0);
        canvas.draw_line_aa(cx + 5.0 * s, cy - 1.0 * s, cx, cy - 6.0 * s, lw, arrow_col, 1.0);
        canvas.draw_line_aa(cx - 6.5 * s, cy + 7.5 * s, cx + 6.5 * s, cy + 7.5 * s, lw, arrow_col, 0.85);

        let prompt = if drop_hovered {
            format!("松开立即发送至 {peer_name}")
        } else {
            "拖入文件或文件夹\n松手立即发送".to_string()
        };
        let text_top = (cy + 24.0 * s).round() as i32;
        texts.push(TextItem {
            text: prompt,
            rect: RECT {
                left: drop_rc.left + 4,
                top: text_top,
                right: drop_rc.right - 4,
                bottom: (drop_rc.bottom - 2).max(text_top + (34.0 * s).round() as i32),
            },
            rgb: if drop_hovered { 0xFFFFFF } else { 0x9CA3AF },
            bold: drop_hovered,
            small: true,
            flags: DT_CENTER | DT_WORDBREAK | DT_NOPREFIX,
        });
    } else {
        // 有记录态：无边框极浅蓝透明提示条
        canvas.fill_rrect(
            drop_rc.left as f32,
            drop_rc.top as f32,
            drop_rc.width() as f32,
            drop_rc.height() as f32,
            6.0 * s,
            0x3B82F6,
            if drop_hovered { 0.28 } else { 0.12 },
        );
        let prompt = if drop_hovered {
            format!("松开立即发送至 {peer_name}")
        } else {
            "＋ 拖入文件至此区任意位置立即发送".to_string()
        };
        texts.push(TextItem {
            text: prompt,
            rect: RECT {
                left: drop_rc.left + 6,
                top: drop_rc.top,
                right: drop_rc.right - 6,
                bottom: drop_rc.bottom,
            },
            rgb: if drop_hovered { 0xFFFFFF } else { 0x93C5FD },
            bold: drop_hovered,
            small: true,
            flags: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        });
    }

    if layout.send_list_rect.height() >= (28.0 * s).round() as i32 {
        let row_h = (36.0 * s).round() as i32;
        let max_rows = (layout.send_list_rect.height() / row_h).max(1) as usize;
        for (vis_idx, rec) in outgoing.iter().skip(send_scroll).take(max_rows).enumerate() {
            let ry = layout.send_list_rect.top + (vis_idx as i32) * row_h;
            let row_w = layout.send_list_rect.width();
            canvas.fill_rrect(
                layout.send_list_rect.left as f32,
                ry as f32,
                row_w as f32,
                (row_h - (2.0 * s).round() as i32) as f32,
                6.0 * s,
                0xFFFFFF,
                0.05,
            );
            texts.push(TextItem {
                text: rec.title.clone(),
                rect: RECT {
                    left: layout.send_list_rect.left + (6.0 * s).round() as i32,
                    top: ry + (2.0 * s).round() as i32,
                    right: layout.send_list_rect.right - (6.0 * s).round() as i32,
                    bottom: ry + (17.0 * s).round() as i32,
                },
                rgb: 0xF2F5FA,
                bold: true,
                small: true,
                flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            });
            let (sub_txt, sub_rgb) = match &rec.status {
                TransferStatus::InProgress => {
                    let pct = (rec.fraction_completed() * 100.0).round() as i32;
                    (
                        format!(
                            "{pct}% · {} / {}",
                            format_byte_size(rec.completed_bytes),
                            format_byte_size(rec.total_bytes)
                        ),
                        0x9CA3AF,
                    )
                }
                TransferStatus::Completed => (format!("✓ 已发送 · {}", format_byte_size(rec.total_bytes)), 0x34D399),
                TransferStatus::Failed(r) => (format!("失败：{r}"), 0xF87171),
            };
            texts.push(TextItem {
                text: sub_txt,
                rect: RECT {
                    left: layout.send_list_rect.left + (6.0 * s).round() as i32,
                    top: ry + (16.0 * s).round() as i32,
                    right: layout.send_list_rect.right - (6.0 * s).round() as i32,
                    bottom: ry + (30.0 * s).round() as i32,
                },
                rgb: sub_rgb,
                bold: false,
                small: true,
                flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            });
            if rec.status == TransferStatus::InProgress {
                let bar_y = (ry + row_h - (6.0 * s).round() as i32) as f32;
                let bar_w = (row_w as f32 - 12.0 * s).max(1.0);
                canvas.fill_rrect(layout.send_list_rect.left as f32 + 6.0 * s, bar_y, bar_w, 2.5 * s, 1.2 * s, 0xFFFFFF, 0.14);
                let fill_w = bar_w * (rec.fraction_completed().clamp(0.0, 1.0) as f32);
                if fill_w > 1.0 {
                    canvas.fill_rrect(layout.send_list_rect.left as f32 + 6.0 * s, bar_y, fill_w, 2.5 * s, 1.2 * s, 0x2F84F6, 1.0);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_recv_section(
    canvas: &mut PixelCanvas,
    texts: &mut Vec<TextItem>,
    layout: &DockSectionsLayout,
    entries: &[RecvDisplayEntry],
    recv_scroll: usize,
    hovered_row: Option<usize>,
    hovered_reveal: Option<usize>,
    s: f32,
) {
    let zone = layout.recv_card_rect;
    // 沉静深墨绿收件托盘底色渐变，满铺整个分区（与上方投递面形成明暗对比）
    canvas.fill_rrect_vgrad(
        zone.left as f32,
        zone.top as f32,
        zone.width() as f32,
        zone.height() as f32,
        0.0,
        0x132420,
        0x11151C,
        1.0,
    );
    // 左侧 2.5px 主题绿指示条
    canvas.fill_rrect(
        zone.left as f32,
        zone.top as f32,
        2.5 * s,
        zone.height() as f32,
        0.0,
        0x34D399,
        0.78,
    );

    texts.push(TextItem {
        text: "↓ 对方发来".into(),
        rect: RECT {
            left: zone.left + (14.0 * s).round() as i32,
            top: zone.top + (10.0 * s).round() as i32,
            right: layout.recv_open_btn_rect.left - (8.0 * s).round() as i32,
            bottom: zone.top + (31.0 * s).round() as i32,
        },
        rgb: 0x34D399,
        bold: true,
        small: true,
        flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    });

    for (btn_rc, lbl) in [
        (layout.recv_open_btn_rect, "目录"),
        (layout.recv_clear_btn_rect, "清空"),
    ] {
        canvas.fill_rrect(
            btn_rc.left as f32,
            btn_rc.top as f32,
            btn_rc.width() as f32,
            btn_rc.height() as f32,
            (btn_rc.height() as f32) * 0.5,
            0xFFFFFF,
            0.09,
        );
        texts.push(TextItem {
            text: lbl.to_string(),
            rect: RECT {
                left: btn_rc.left,
                top: btn_rc.top,
                right: btn_rc.right,
                bottom: btn_rc.bottom,
            },
            rgb: 0xB8C2D0,
            bold: false,
            small: true,
            flags: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        });
    }

    let list_rc = layout.recv_list_rect;
    if entries.is_empty() {
        let cx = (list_rc.left + list_rc.right) as f32 * 0.5;
        let cy = (list_rc.top + list_rc.bottom) as f32 * 0.5 - 16.0 * s;
        canvas.fill_circle(cx, cy, 18.0 * s, 0x34D399, 0.15);
        let lw = (1.8 * s).max(1.4);
        canvas.draw_line_aa(cx, cy - 6.0 * s, cx, cy + 4.5 * s, lw, 0x5EEAD4, 1.0);
        canvas.draw_line_aa(cx - 5.0 * s, cy - 0.5 * s, cx, cy + 4.5 * s, lw, 0x5EEAD4, 1.0);
        canvas.draw_line_aa(cx + 5.0 * s, cy - 0.5 * s, cx, cy + 4.5 * s, lw, 0x5EEAD4, 1.0);
        canvas.draw_line_aa(cx - 6.5 * s, cy + 7.5 * s, cx + 6.5 * s, cy + 7.5 * s, lw, 0x5EEAD4, 0.85);

        let text_top = (cy + 24.0 * s).round() as i32;
        texts.push(TextItem {
            text: "等待对方发送文件\n收到后可直接拖出使用".into(),
            rect: RECT {
                left: list_rc.left + 4,
                top: text_top,
                right: list_rc.right - 4,
                bottom: (list_rc.bottom - 2).max(text_top + (34.0 * s).round() as i32),
            },
            rgb: 0x9CA3AF,
            bold: false,
            small: true,
            flags: DT_CENTER | DT_WORDBREAK | DT_NOPREFIX,
        });
        return;
    }

    let row_h = (36.0 * s).round() as i32;
    let max_rows = (list_rc.height() / row_h).max(1) as usize;
    for (vis_idx, entry) in entries.iter().skip(recv_scroll).take(max_rows).enumerate() {
        let actual_idx = recv_scroll + vis_idx;
        let ry = list_rc.top + (vis_idx as i32) * row_h;
        let row_w = list_rc.width();
        let is_hov = hovered_row == Some(actual_idx);
        canvas.fill_rrect(
            list_rc.left as f32,
            ry as f32,
            row_w as f32,
            (row_h - (2.0 * s).round() as i32) as f32,
            6.0 * s,
            0xFFFFFF,
            if is_hov { 0.11 } else { 0.05 },
        );

        match entry {
            RecvDisplayEntry::Progress {
                title,
                subtitle,
                fraction,
                is_failed,
            } => {
                texts.push(TextItem {
                    text: title.clone(),
                    rect: RECT {
                        left: list_rc.left + (6.0 * s).round() as i32,
                        top: ry + (2.0 * s).round() as i32,
                        right: list_rc.right - (6.0 * s).round() as i32,
                        bottom: ry + (17.0 * s).round() as i32,
                    },
                    rgb: 0xF2F5FA,
                    bold: true,
                    small: true,
                    flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                });
                texts.push(TextItem {
                    text: subtitle.clone(),
                    rect: RECT {
                        left: list_rc.left + (6.0 * s).round() as i32,
                        top: ry + (16.0 * s).round() as i32,
                        right: list_rc.right - (6.0 * s).round() as i32,
                        bottom: ry + (30.0 * s).round() as i32,
                    },
                    rgb: if *is_failed { 0xF87171 } else { 0x9CA3AF },
                    bold: false,
                    small: true,
                    flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                });
                if !*is_failed {
                    let bar_y = (ry + row_h - (6.0 * s).round() as i32) as f32;
                    let bar_w = (row_w as f32 - 12.0 * s).max(1.0);
                    canvas.fill_rrect(list_rc.left as f32 + 6.0 * s, bar_y, bar_w, 2.5 * s, 1.2 * s, 0xFFFFFF, 0.14);
                    let fill_w = bar_w * (fraction.clamp(0.0, 1.0) as f32);
                    if fill_w > 1.0 {
                        canvas.fill_rrect(list_rc.left as f32 + 6.0 * s, bar_y, fill_w, 2.5 * s, 1.2 * s, 0x34D399, 1.0);
                    }
                }
            }
            RecvDisplayEntry::BatchDragAll { title, .. } => {
                let rev_w = (22.0 * s).round() as i32;
                texts.push(TextItem {
                    text: title.clone(),
                    rect: RECT {
                        left: list_rc.left + (6.0 * s).round() as i32,
                        top: ry,
                        right: list_rc.right - rev_w - 4,
                        bottom: ry + row_h - 2,
                    },
                    rgb: 0x34D399,
                    bold: true,
                    small: true,
                    flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                });
                paint_reveal_btn(canvas, list_rc.right - rev_w, ry, row_h, rev_w, hovered_reveal == Some(actual_idx), s);
            }
            RecvDisplayEntry::FileDragItem {
                name,
                size_text,
                is_dir,
                indented,
                ..
            } => {
                let left_off = if *indented { (12.0 * s).round() as i32 } else { (6.0 * s).round() as i32 };
                let icon_cx = (list_rc.left + left_off) as f32 + 8.0 * s;
                let icon_cy = ry as f32 + row_h as f32 * 0.5;
                if *is_dir {
                    canvas.fill_rrect(icon_cx - 7.0 * s, icon_cy - 5.0 * s, 14.0 * s, 10.0 * s, 2.0 * s, 0x60A5FA, 0.90);
                } else {
                    canvas.fill_rrect(icon_cx - 6.0 * s, icon_cy - 7.0 * s, 12.0 * s, 14.0 * s, 2.0 * s, 0x34D399, 0.88);
                }
                let rev_w = (22.0 * s).round() as i32;
                let meta_w = (54.0 * s).round() as i32;
                let text_l = list_rc.left + left_off + (18.0 * s).round() as i32;
                let meta_l = list_rc.right - rev_w - meta_w;
                texts.push(TextItem {
                    text: name.clone(),
                    rect: RECT {
                        left: text_l,
                        top: ry,
                        right: meta_l - 4,
                        bottom: ry + row_h - 2,
                    },
                    rgb: 0xF2F5FA,
                    bold: false,
                    small: true,
                    flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                });
                texts.push(TextItem {
                    text: size_text.clone(),
                    rect: RECT {
                        left: meta_l,
                        top: ry,
                        right: list_rc.right - rev_w - 2,
                        bottom: ry + row_h - 2,
                    },
                    rgb: 0x9CA3AF,
                    bold: false,
                    small: true,
                    flags: DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                });
                paint_reveal_btn(canvas, list_rc.right - rev_w, ry, row_h, rev_w, hovered_reveal == Some(actual_idx), s);
            }
        }
    }
}

fn paint_reveal_btn(canvas: &mut PixelCanvas, x: i32, ry: i32, row_h: i32, w: i32, hovered: bool, s: f32) {
    let bx = x as f32 + 2.0 * s;
    let by = ry as f32 + (row_h as f32 - 18.0 * s) * 0.5;
    let bw = (w as f32 - 4.0 * s).max(12.0);
    if hovered {
        canvas.fill_rrect(bx, by, bw, 18.0 * s, 4.0 * s, 0xFFFFFF, 0.16);
    }
    canvas.draw_snip_icon(
        SnipIcon::Save,
        bx + bw * 0.5,
        by + 9.0 * s,
        10.5 * s,
        if hovered { 0xF2F5FA } else { 0x9CA3AF },
        0.92,
    );
}

#[inline]
fn rgb_to_colorref(rgb: u32) -> u32 {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    (b << 16) | (g << 8) | r
}

fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
