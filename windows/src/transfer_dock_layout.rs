use crate::protocol::{ScreenEdge, TransferPurpose};
use crate::transfer::{TransferDirection, TransferProgressRecord};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl DockRect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            left: x,
            top: y,
            right: x + w.max(0),
            bottom: y + h.max(0),
        }
    }

    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub fn intersects(self, other: Self) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockSectionsLayout {
    pub is_horizontal_split: bool,
    pub header_rect: DockRect,
    pub collapse_btn_rect: DockRect,
    pub close_btn_rect: DockRect,
    pub send_card_rect: DockRect,
    pub send_pick_btn_rect: DockRect,
    pub send_drop_rect: DockRect,
    pub send_list_rect: DockRect,
    pub recv_card_rect: DockRect,
    pub recv_open_btn_rect: DockRect,
    pub recv_clear_btn_rect: DockRect,
    pub recv_list_rect: DockRect,
}

#[inline]
fn scaled(px: f32, scale: f32) -> i32 {
    (px * scale.max(1.0)).round() as i32
}

/// 计算 Windows 贴边文件通信浮窗在屏幕坐标（Y 轴向下）的窗口矩形，避开任务栏工作区 `work_rect`
pub fn compute_dock_window_rect(
    edge: ScreenEdge,
    collapsed: bool,
    monitor_rect: DockRect,
    work_rect: DockRect,
    scale: f32,
) -> DockRect {
    let s = scale.clamp(1.0, 2.5);
    let base_work = if work_rect.width() > 40 && work_rect.height() > 40 {
        work_rect
    } else {
        monitor_rect
    };
    let margin = scaled(6.0, s);

    let (w, h) = if collapsed {
        match edge {
            ScreenEdge::Left | ScreenEdge::Right => (
                scaled(34.0, s),
                scaled(136.0, s).min((base_work.height() - margin * 2).max(scaled(80.0, s))),
            ),
            ScreenEdge::Top | ScreenEdge::Bottom => (
                scaled(176.0, s).min((base_work.width() - margin * 2).max(scaled(120.0, s))),
                scaled(34.0, s),
            ),
        }
    } else {
        match edge {
            ScreenEdge::Left | ScreenEdge::Right => {
                let desired_h = ((base_work.height() as f32) * 0.68)
                    .clamp(340.0 * s, 460.0 * s)
                    .round() as i32;
                let clamped_h = desired_h.min((base_work.height() - margin * 2).max(scaled(220.0, s)));
                let clamped_w = scaled(276.0, s).min((base_work.width() - margin * 2).max(scaled(200.0, s)));
                (clamped_w, clamped_h)
            }
            ScreenEdge::Top | ScreenEdge::Bottom => {
                let desired_w = ((base_work.width() as f32) * 0.62)
                    .clamp(480.0 * s, 620.0 * s)
                    .round() as i32;
                let clamped_w = desired_w.min((base_work.width() - margin * 2).max(scaled(320.0, s)));
                let clamped_h = scaled(224.0, s).min((base_work.height() - margin * 2).max(scaled(180.0, s)));
                (clamped_w, clamped_h)
            }
        }
    };

    let (x, y) = match edge {
        ScreenEdge::Left => {
            let min_x = monitor_rect.left.max(base_work.left) + margin;
            let max_x = (base_work.right - w - margin).max(min_x);
            let min_y = base_work.top + margin;
            let max_y = (base_work.bottom - h - margin).max(min_y);
            let cy = base_work.top + (base_work.height() - h) / 2;
            (min_x.min(max_x), cy.clamp(min_y, max_y))
        }
        ScreenEdge::Right => {
            let min_x = base_work.left + margin;
            let max_x = (monitor_rect.right.min(base_work.right) - w - margin).max(min_x);
            let min_y = base_work.top + margin;
            let max_y = (base_work.bottom - h - margin).max(min_y);
            let cy = base_work.top + (base_work.height() - h) / 2;
            (max_x.max(min_x), cy.clamp(min_y, max_y))
        }
        ScreenEdge::Top => {
            let min_x = base_work.left + margin;
            let max_x = (base_work.right - w - margin).max(min_x);
            let cx = base_work.left + (base_work.width() - w) / 2;
            let min_y = base_work.top + margin;
            let max_y = (base_work.bottom - h - margin).max(min_y);
            (cx.clamp(min_x, max_x), min_y.min(max_y))
        }
        ScreenEdge::Bottom => {
            let min_x = base_work.left + margin;
            let max_x = (base_work.right - w - margin).max(min_x);
            let cx = base_work.left + (base_work.width() - w) / 2;
            let min_y = base_work.top + margin;
            let max_y = (base_work.bottom - h - margin).max(min_y);
            (cx.clamp(min_x, max_x), max_y.max(min_y))
        }
    };

    DockRect::new(x, y, w, h)
}

/// 计算浮窗内部各交互子区域与按钮几何矩形
pub fn compute_dock_sections(
    edge: ScreenEdge,
    width: i32,
    height: i32,
    scale: f32,
    has_send_records: bool,
) -> DockSectionsLayout {
    let s = scale.clamp(1.0, 2.5);
    let pad = scaled(10.0, s);
    let div = scaled(2.0, s).max(1);
    let header_h = scaled(38.0, s);

    let header_rect = DockRect::new(0, 0, width, header_h);
    let btn_sz = scaled(22.0, s);
    let btn_y = (header_h - btn_sz) / 2;
    let close_x = (width - pad - btn_sz).max(pad);
    let collapse_x = (close_x - scaled(6.0, s) - btn_sz).max(pad);
    let close_btn_rect = DockRect::new(close_x, btn_y, btn_sz, btn_sz);
    let collapse_btn_rect = DockRect::new(collapse_x, btn_y, btn_sz, btn_sz);

    let body_top = header_h + 1;
    let body_h = (height - body_top).max(40);
    let body_w = width.max(80);

    let is_horizontal_split = matches!(edge, ScreenEdge::Top | ScreenEdge::Bottom);
    let (send_card_rect, recv_card_rect) = if is_horizontal_split {
        let half_w = (body_w - div).max(60) / 2;
        (
            DockRect::new(0, body_top, half_w, body_h),
            DockRect::new(half_w + div, body_top, body_w - half_w - div, body_h),
        )
    } else {
        let send_h = ((body_h - div) * 48 / 100).max(60);
        let recv_h = (body_h - div - send_h).max(60);
        (
            DockRect::new(0, body_top, body_w, send_h),
            DockRect::new(0, body_top + send_h + div, body_w, recv_h),
        )
    };

    let pad_x = scaled(12.0, s);
    let pad_y = scaled(10.0, s);
    let sec_hdr_h = scaled(22.0, s);
    let btn_h = scaled(20.0, s);

    // 我方发送区布局（满宽无套框）
    let pick_w = scaled(54.0, s);
    let send_pick_btn_rect = DockRect::new(
        send_card_rect.right - pad_x - pick_w,
        send_card_rect.top + pad_y,
        pick_w,
        btn_h,
    );
    let send_inner_x = send_card_rect.left + pad_x;
    let send_inner_w = (send_card_rect.width() - pad_x * 2).max(20);
    let send_content_top = send_card_rect.top + pad_y + sec_hdr_h + scaled(6.0, s);
    let send_content_bottom = (send_card_rect.bottom - pad_y).max(send_content_top + 10);

    let (send_drop_rect, send_list_rect) = if has_send_records {
        let compact_drop_h = scaled(24.0, s);
        let drop_r = DockRect::new(send_inner_x, send_content_top, send_inner_w, compact_drop_h);
        let list_top = drop_r.bottom + scaled(6.0, s);
        let list_r = DockRect::new(
            send_inner_x,
            list_top,
            send_inner_w,
            (send_content_bottom - list_top).max(0),
        );
        (drop_r, list_r)
    } else {
        let drop_r = DockRect::new(
            send_inner_x,
            send_content_top,
            send_inner_w,
            (send_content_bottom - send_content_top).max(24),
        );
        let list_r = DockRect::new(send_inner_x, send_content_bottom, send_inner_w, 0);
        (drop_r, list_r)
    };

    // 对方发来区布局（满宽无套框）
    let clear_w = scaled(44.0, s);
    let open_w = scaled(44.0, s);
    let recv_clear_btn_rect = DockRect::new(
        recv_card_rect.right - pad_x - clear_w,
        recv_card_rect.top + pad_y,
        clear_w,
        btn_h,
    );
    let recv_open_btn_rect = DockRect::new(
        recv_clear_btn_rect.left - scaled(6.0, s) - open_w,
        recv_card_rect.top + pad_y,
        open_w,
        btn_h,
    );
    let recv_list_top = recv_card_rect.top + pad_y + sec_hdr_h + scaled(6.0, s);
    let recv_list_bottom = (recv_card_rect.bottom - pad_y).max(recv_list_top);
    let recv_list_rect = DockRect::new(
        recv_card_rect.left + pad_x,
        recv_list_top,
        (recv_card_rect.width() - pad_x * 2).max(20),
        recv_list_bottom - recv_list_top,
    );

    DockSectionsLayout {
        is_horizontal_split,
        header_rect,
        collapse_btn_rect,
        close_btn_rect,
        send_card_rect,
        send_pick_btn_rect,
        send_drop_rect,
        send_list_rect,
        recv_card_rect,
        recv_open_btn_rect,
        recv_clear_btn_rect,
        recv_list_rect,
    }
}

/// 拆分传输记录为「我方发送」与「对方发来」两栏（过滤内部剪贴板文件同步）
pub fn partition_dock_records(
    records: &[TransferProgressRecord],
    max_per_section: usize,
) -> (Vec<TransferProgressRecord>, Vec<TransferProgressRecord>) {
    if max_per_section == 0 {
        return (Vec::new(), Vec::new());
    }
    let mut outgoing = Vec::new();
    let mut incoming = Vec::new();

    for rec in records {
        if rec.purpose == TransferPurpose::ClipboardSync {
            continue;
        }
        match rec.direction {
            TransferDirection::Sending => {
                if outgoing.len() < max_per_section {
                    outgoing.push(rec.clone());
                }
            }
            TransferDirection::Receiving => {
                if incoming.len() < max_per_section {
                    incoming.push(rec.clone());
                }
            }
        }
    }
    (outgoing, incoming)
}

#[cfg(test)]
mod tests {
    use super::{compute_dock_sections, compute_dock_window_rect, partition_dock_records, DockRect};
    use crate::protocol::{ScreenEdge, TransferPurpose};
    use crate::transfer::{TransferDirection, TransferProgressRecord, TransferStatus};
    use std::path::PathBuf;

    fn make_record(id: &str, dir: TransferDirection, purpose: TransferPurpose) -> TransferProgressRecord {
        TransferProgressRecord {
            id: id.into(),
            direction: dir,
            purpose,
            title: format!("{id}.bin"),
            total_bytes: 1024,
            completed_bytes: 512,
            status: TransferStatus::InProgress,
            saved_paths: vec![PathBuf::from("C:\\tmp\\file.bin")],
        }
    }

    #[test]
    fn dock_window_rect_stays_inside_work_area_and_handles_all_edges() {
        let monitor = DockRect::new(0, 0, 1920, 1080);
        let work = DockRect::new(0, 0, 1920, 1032); // 底部 48px 任务栏

        let left = compute_dock_window_rect(ScreenEdge::Left, false, monitor, work, 1.0);
        assert_eq!(left.left, 6);
        assert_eq!(left.width(), 276);
        assert_eq!(left.height(), 460);
        assert!(left.bottom <= work.bottom - 6);

        let right = compute_dock_window_rect(ScreenEdge::Right, false, monitor, work, 1.0);
        assert_eq!(right.right, 1914);
        assert_eq!(right.width(), 276);

        let top = compute_dock_window_rect(ScreenEdge::Top, false, monitor, work, 1.0);
        assert_eq!(top.top, 6);
        assert_eq!(top.height(), 224);
        assert_eq!(top.width(), 620);

        let bottom = compute_dock_window_rect(ScreenEdge::Bottom, false, monitor, work, 1.0);
        assert_eq!(bottom.bottom, 1032 - 6);
        assert_eq!(bottom.height(), 224);

        let collapsed_right = compute_dock_window_rect(ScreenEdge::Right, true, monitor, work, 1.0);
        assert_eq!(collapsed_right.width(), 34);
        assert_eq!(collapsed_right.height(), 136);
        assert_eq!(collapsed_right.right, 1914);
    }

    #[test]
    fn dock_sections_never_overlap_and_partition_filters_clipboard_sync() {
        let vert = compute_dock_sections(ScreenEdge::Right, 276, 460, 1.0, true);
        assert!(!vert.is_horizontal_split);
        assert!(!vert.send_card_rect.intersects(vert.recv_card_rect));
        assert!(!vert.collapse_btn_rect.intersects(vert.close_btn_rect));
        assert!(vert.send_card_rect.contains(vert.send_pick_btn_rect.left, vert.send_pick_btn_rect.top));

        let horiz = compute_dock_sections(ScreenEdge::Bottom, 620, 224, 1.0, false);
        assert!(horiz.is_horizontal_split);
        assert!(!horiz.send_card_rect.intersects(horiz.recv_card_rect));
        assert!(!horiz.recv_open_btn_rect.intersects(horiz.recv_clear_btn_rect));

        let records = vec![
            make_record("s1", TransferDirection::Sending, TransferPurpose::DropZone),
            make_record("c1", TransferDirection::Sending, TransferPurpose::ClipboardSync),
            make_record("r1", TransferDirection::Receiving, TransferPurpose::DropZone),
            make_record("r2", TransferDirection::Receiving, TransferPurpose::DragRelay),
            make_record("c2", TransferDirection::Receiving, TransferPurpose::ClipboardSync),
        ];
        let (out, inc) = partition_dock_records(&records, 10);
        assert_eq!(out.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["s1"]);
        assert_eq!(inc.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["r1", "r2"]);
    }
}
