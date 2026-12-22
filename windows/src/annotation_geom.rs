#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnnotationShape {
    Rect {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        color: u32,
        width: i32,
    },
    Ellipse {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        color: u32,
        width: i32,
    },
    Arrow {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        color: u32,
        width: i32,
        has_arrowhead: bool,
    },
    Pen {
        pts: Vec<(i32, i32)>,
        color: u32,
        width: i32,
    },
    Highlighter {
        pts: Vec<(i32, i32)>,
        color: u32,
        width: i32,
    },
    Mosaic {
        pts: Vec<(i32, i32)>,
        radius: i32,
    },
    Text {
        x: i32,
        y: i32,
        text: String,
        color: u32,
        font_px: i32,
    },
}

#[inline]
pub fn normalize_bounds(x1: i32, y1: i32, x2: i32, y2: i32) -> (i32, i32, i32, i32) {
    (x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2))
}

pub fn snap_line_end(x1: i32, y1: i32, x2: i32, y2: i32) -> (i32, i32) {
    let dx = (x2 - x1) as f64;
    let dy = (y2 - y1) as f64;
    let dist = dx.hypot(dy);
    if dist < 1.0 {
        return (x2, y2);
    }
    let sector = ((dy.atan2(dx) / std::f64::consts::FRAC_PI_4).round() as i32).rem_euclid(8);
    match sector {
        0 | 4 => (x2, y1),
        2 | 6 => (x1, y2),
        _ => {
            let sx = if sector == 1 || sector == 7 { 1.0 } else { -1.0 };
            let sy = if sector == 1 || sector == 3 { 1.0 } else { -1.0 };
            let proj = ((dx * sx + dy * sy) * 0.5).max(0.0).round() as i32;
            (x1 + (sx as i32) * proj, y1 + (sy as i32) * proj)
        }
    }
}

pub fn constrain_square_end(x1: i32, y1: i32, x2: i32, y2: i32) -> (i32, i32) {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let side = dx.abs().max(dy.abs());
    let sx = if dx >= 0 { 1 } else { -1 };
    let sy = if dy >= 0 { 1 } else { -1 };
    (x1 + sx * side, y1 + sy * side)
}

pub fn measure_text_approx(text: &str, font_px: i32) -> (i32, i32) {
    let f = font_px.max(10) as f32;
    let mut w = 0.0f32;
    for ch in text.chars() {
        if ch.is_ascii() {
            w += f * 0.58;
        } else {
            w += f * 1.0;
        }
    }
    let h = (f * 1.32).round() as i32;
    ((w.ceil() as i32).max(24), h.max(16))
}

pub fn annotation_bounds(ann: &AnnotationShape) -> (i32, i32, i32, i32) {
    match ann {
        AnnotationShape::Rect { x1, y1, x2, y2, width, .. }
        | AnnotationShape::Ellipse { x1, y1, x2, y2, width, .. } => {
            let (l, t, r, b) = normalize_bounds(*x1, *y1, *x2, *y2);
            let pad = (*width / 2).max(1);
            (l - pad, t - pad, r + pad, b + pad)
        }
        AnnotationShape::Arrow { x1, y1, x2, y2, width, .. } => {
            let (l, t, r, b) = normalize_bounds(*x1, *y1, *x2, *y2);
            let pad = (*width).max(4);
            (l - pad, t - pad, r + pad, b + pad)
        }
        AnnotationShape::Pen { pts, width, .. } => {
            let (l, t, r, b) = points_bounds(pts);
            let pad = (*width / 2).max(2);
            (l - pad, t - pad, r + pad, b + pad)
        }
        AnnotationShape::Highlighter { pts, width, .. } => {
            let (l, t, r, b) = points_bounds(pts);
            let pad = ((*width * 3).max(12)) / 2;
            (l - pad, t - pad, r + pad, b + pad)
        }
        AnnotationShape::Mosaic { pts, radius } => {
            let (l, t, r, b) = points_bounds(pts);
            let pad = (*radius).max(4);
            (l - pad, t - pad, r + pad, b + pad)
        }
        AnnotationShape::Text { x, y, text, font_px, .. } => {
            let (tw, th) = measure_text_approx(text, *font_px);
            (*x, *y, *x + tw, *y + th)
        }
    }
}

fn points_bounds(pts: &[(i32, i32)]) -> (i32, i32, i32, i32) {
    let Some(&(fx, fy)) = pts.first() else {
        return (0, 0, 0, 0);
    };
    let (mut l, mut t, mut r, mut b) = (fx, fy, fx, fy);
    for &(px, py) in &pts[1..] {
        l = l.min(px);
        t = t.min(py);
        r = r.max(px);
        b = b.max(py);
    }
    (l, t, r, b)
}

fn dist_to_segment(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-4 {
        return (px - ax).hypot(py - ay);
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = ax + t * dx;
    let proj_y = ay + t * dy;
    (px - proj_x).hypot(py - proj_y)
}

fn polyline_hit_test(pts: &[(i32, i32)], x: i32, y: i32, tol: f64) -> bool {
    if pts.is_empty() {
        return false;
    }
    if pts.len() == 1 {
        return ((pts[0].0 - x) as f64).hypot((pts[0].1 - y) as f64) <= tol;
    }
    for i in 0..(pts.len() - 1) {
        let d = dist_to_segment(
            x as f64,
            y as f64,
            pts[i].0 as f64,
            pts[i].1 as f64,
            pts[i + 1].0 as f64,
            pts[i + 1].1 as f64,
        );
        if d <= tol {
            return true;
        }
    }
    false
}

pub fn hit_test_annotation(ann: &AnnotationShape, x: i32, y: i32, tolerance: i32) -> bool {
    let tol = tolerance.max(2);
    match ann {
        AnnotationShape::Rect { x1, y1, x2, y2, width, .. } => {
            let (l, t, r, b) = normalize_bounds(*x1, *y1, *x2, *y2);
            let m = tol + *width / 2;
            let in_outer = x >= l - m && x <= r + m && y >= t - m && y <= b + m;
            if !in_outer {
                return false;
            }
            let in_inner = (r - l) > m * 2
                && (b - t) > m * 2
                && x > l + m
                && x < r - m
                && y > t + m
                && y < b - m;
            !in_inner
        }
        AnnotationShape::Ellipse { x1, y1, x2, y2, width, .. } => {
            let (l, t, r, b) = normalize_bounds(*x1, *y1, *x2, *y2);
            let rx = ((r - l) as f64 * 0.5).max(1.0);
            let ry = ((b - t) as f64 * 0.5).max(1.0);
            let cx = (l + r) as f64 * 0.5;
            let cy = (t + b) as f64 * 0.5;
            let norm = ((x as f64 - cx) / rx).hypot((y as f64 - cy) / ry);
            let margin = (tol as f64 + *width as f64 * 0.5) / rx.min(ry);
            (norm - 1.0).abs() <= margin
        }
        AnnotationShape::Arrow { x1, y1, x2, y2, width, .. } => {
            dist_to_segment(x as f64, y as f64, *x1 as f64, *y1 as f64, *x2 as f64, *y2 as f64)
                <= (tol + *width) as f64
        }
        AnnotationShape::Pen { pts, width, .. } => {
            polyline_hit_test(pts, x, y, tol as f64 + *width as f64 * 0.5)
        }
        AnnotationShape::Highlighter { pts, width, .. } => {
            polyline_hit_test(pts, x, y, tol as f64 + (*width as f64 * 1.6))
        }
        AnnotationShape::Mosaic { pts, radius } => {
            polyline_hit_test(pts, x, y, *radius as f64 + tol as f64 * 0.5)
        }
        AnnotationShape::Text { x: tx, y: ty, text, font_px, .. } => {
            let (tw, th) = measure_text_approx(text, *font_px);
            let m = (tol / 2).max(4);
            x >= *tx - m && x <= *tx + tw + m && y >= *ty - m && y <= *ty + th + m
        }
    }
}

pub fn annotation_handles(ann: &AnnotationShape) -> Vec<(i32, i32)> {
    match ann {
        AnnotationShape::Rect { x1, y1, x2, y2, .. }
        | AnnotationShape::Ellipse { x1, y1, x2, y2, .. } => {
            let (l, t, r, b) = normalize_bounds(*x1, *y1, *x2, *y2);
            vec![(l, t), (r, t), (r, b), (l, b)]
        }
        AnnotationShape::Arrow { x1, y1, x2, y2, .. } => vec![(*x1, *y1), (*x2, *y2)],
        _ => Vec::new(),
    }
}

pub fn hit_test_annotation_handle(ann: &AnnotationShape, x: i32, y: i32, tolerance: i32) -> Option<usize> {
    let tol = tolerance.max(4) as f64;
    for (idx, (hx, hy)) in annotation_handles(ann).into_iter().enumerate() {
        if ((x - hx) as f64).hypot((y - hy) as f64) <= tol {
            return Some(idx);
        }
    }
    None
}

pub fn translate_annotation(ann: &mut AnnotationShape, dx: i32, dy: i32) {
    match ann {
        AnnotationShape::Rect { x1, y1, x2, y2, .. }
        | AnnotationShape::Ellipse { x1, y1, x2, y2, .. }
        | AnnotationShape::Arrow { x1, y1, x2, y2, .. } => {
            *x1 += dx;
            *y1 += dy;
            *x2 += dx;
            *y2 += dy;
        }
        AnnotationShape::Pen { pts, .. }
        | AnnotationShape::Highlighter { pts, .. }
        | AnnotationShape::Mosaic { pts, .. } => {
            for (px, py) in pts.iter_mut() {
                *px += dx;
                *py += dy;
            }
        }
        AnnotationShape::Text { x, y, .. } => {
            *x += dx;
            *y += dy;
        }
    }
}

pub fn annotation_handle_anchor(ann: &AnnotationShape, handle_idx: usize) -> Option<(i32, i32)> {
    match ann {
        AnnotationShape::Rect { x1, y1, x2, y2, .. }
        | AnnotationShape::Ellipse { x1, y1, x2, y2, .. } => {
            let (l, t, r, b) = normalize_bounds(*x1, *y1, *x2, *y2);
            let corners = [(l, t), (r, t), (r, b), (l, b)];
            (handle_idx < 4).then(|| corners[(handle_idx + 2) % 4])
        }
        AnnotationShape::Arrow { x1, y1, x2, y2, .. } => match handle_idx {
            0 => Some((*x2, *y2)),
            1 => Some((*x1, *y1)),
            _ => None,
        },
        _ => None,
    }
}

pub fn update_annotation_handle_with_anchor(
    ann: &mut AnnotationShape,
    handle_idx: usize,
    anchor: (i32, i32),
    x: i32,
    y: i32,
    shift: bool,
) {
    match ann {
        AnnotationShape::Rect { x1, y1, x2, y2, .. }
        | AnnotationShape::Ellipse { x1, y1, x2, y2, .. } => {
            if handle_idx < 4 {
                let (ax, ay) = anchor;
                let (nx, ny) = if shift { constrain_square_end(ax, ay, x, y) } else { (x, y) };
                *x1 = ax;
                *y1 = ay;
                *x2 = nx;
                *y2 = ny;
            }
        }
        AnnotationShape::Arrow { x1, y1, x2, y2, .. } => {
            let (ax, ay) = anchor;
            let (nx, ny) = if shift { snap_line_end(ax, ay, x, y) } else { (x, y) };
            if handle_idx == 0 {
                *x1 = nx;
                *y1 = ny;
                *x2 = ax;
                *y2 = ay;
            } else if handle_idx == 1 {
                *x1 = ax;
                *y1 = ay;
                *x2 = nx;
                *y2 = ny;
            }
        }
        _ => {}
    }
}

pub fn update_annotation_handle(ann: &mut AnnotationShape, handle_idx: usize, x: i32, y: i32, shift: bool) {
    if let Some(anchor) = annotation_handle_anchor(ann, handle_idx) {
        update_annotation_handle_with_anchor(ann, handle_idx, anchor, x, y, shift);
    }
}
