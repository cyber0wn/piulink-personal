use crate::chrome::{dot, fill, inside, monitor_colored, rect, rgb, rounded, scale, text};
use std::ptr::null_mut;
use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::*};

#[derive(Clone, Copy)]
pub(super) struct Palette {
    canvas: u32,
    card: u32,
    border: u32,
    selected: u32,
    ink: u32,
    muted: u32,
    progress: u32,
    accent: u32,
    on_accent: u32,
    danger: u32,
    danger_pill: u32,
}

impl Palette {
    pub(super) fn new(dark: bool) -> Self {
        if dark {
            Self {
                canvas: rgb(16, 17, 19),
                card: rgb(28, 30, 34),
                border: rgb(52, 54, 60),
                selected: rgb(56, 59, 67),
                ink: rgb(244, 244, 246),
                muted: rgb(158, 159, 167),
                progress: rgb(48, 209, 88),
                accent: rgb(242, 242, 245),
                on_accent: rgb(20, 21, 23),
                danger: rgb(255, 105, 97),
                danger_pill: rgb(54, 32, 32),
            }
        } else {
            Self {
                canvas: rgb(244, 245, 247),
                card: rgb(255, 255, 255),
                border: rgb(220, 222, 228),
                selected: rgb(226, 229, 235),
                ink: rgb(22, 23, 26),
                muted: rgb(110, 112, 120),
                progress: rgb(48, 209, 88),
                accent: rgb(24, 25, 28),
                on_accent: rgb(255, 255, 255),
                danger: rgb(214, 56, 50),
                danger_pill: rgb(254, 234, 232),
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Preparing,
    Negotiating,
    WaitingForFrame,
    Reconnecting,
}

impl Phase {
    fn copy(self, failure: Option<&str>) -> (&str, &str) {
        if let Some(detail) = failure {
            return ("连接未完成", detail);
        }
        match self {
            Self::Preparing => ("正在连接", "正在准备远程桌面…"),
            Self::Negotiating => ("正在连接", "正在协商串流参数…"),
            Self::WaitingForFrame => ("等待远端画面", "已连接到远端，正在接收首帧…"),
            Self::Reconnecting => ("正在重新连接", "与远端的连接已中断，正在重试…"),
        }
    }
}

struct Layout {
    card: RECT,
    badge: RECT,
    heading: RECT,
    phase: RECT,
    progress: RECT,
    leave: RECT,
}

impl Layout {
    fn new(viewport: RECT, dpi: i32) -> Option<Self> {
        let s = |n| scale(dpi, n);
        let width = s(440).min(viewport.right - viewport.left - s(24));
        let height = s(226).min(viewport.bottom - viewport.top - s(16));
        if width < s(248) || height < s(206) {
            return None;
        }
        let left = viewport.left + (viewport.right - viewport.left - width) / 2;
        let top = viewport.top + (viewport.bottom - viewport.top - height) / 2;
        let padding = s(26);
        let content = width - 2 * padding;
        let x = left + padding;
        let badge_top = top + s(23);
        let progress_top = top + height - s(78);
        let phase_top = badge_top + s(53);
        Some(Self {
            card: rect(left, top, width, height),
            badge: rect(x, badge_top, s(40), s(40)),
            heading: rect(x + s(54), badge_top - s(5), content - s(54), s(50)),
            phase: rect(x, phase_top, content, progress_top - phase_top - s(4)),
            progress: rect(x, progress_top, content, s(4)),
            leave: rect(
                left + width - padding - s(112),
                top + height - s(56),
                s(112),
                s(34),
            ),
        })
    }
}

pub(super) fn leave_contains(viewport: RECT, dpi: i32, x: i32, y: i32) -> bool {
    Layout::new(viewport, dpi).is_some_and(|layout| inside(layout.leave, x, y))
}

pub(super) unsafe fn paint(
    dc: HDC,
    viewport: RECT,
    dpi: i32,
    heading: HFONT,
    body: HFONT,
    action: HFONT,
    colors: Palette,
    phase: Phase,
    failure: Option<&str>,
    tick: u8,
    hovered: bool,
) {
    let Some(layout) = Layout::new(viewport, dpi) else {
        fill(dc, viewport, colors.canvas);
        return;
    };
    let s = |n| scale(dpi, n);
    let draw = |dc| {
        fill(dc, layout.card, colors.canvas);
        rounded(dc, layout.card, s(24), colors.card, Some(colors.border));
        monitor_colored(dc, layout.badge, s(13), colors.accent, colors.on_accent);
        dot(
            dc,
            layout.badge.right - s(4),
            layout.badge.bottom - s(4),
            s(4).max(3),
            if failure.is_some() {
                colors.danger
            } else {
                colors.progress
            },
        );
        let (title, detail) = phase.copy(failure);
        paragraph(dc, layout.heading, heading, title, colors.ink, true);
        paragraph(dc, layout.phase, body, detail, colors.muted, false);
        if failure.is_none() {
            let track = layout.progress;
            rounded(dc, track, s(4), colors.selected, None);
            let width = track.right - track.left;
            let indicator = width / 4;
            let step = i32::from(tick) % 16;
            let offset = (width - indicator) * step.min(16 - step) / 8;
            rounded(
                dc,
                rect(track.left + offset, track.top, indicator, s(4)),
                s(4),
                colors.progress,
                None,
            );
        }
        let primary = failure.is_some();
        let pill = (layout.leave.bottom - layout.leave.top).max(2);
        let (btn_fill, btn_ink, btn_outline) = if primary {
            (colors.accent, colors.on_accent, None)
        } else if hovered {
            (colors.danger_pill, colors.danger, Some(colors.border))
        } else {
            (colors.selected, colors.ink, Some(colors.border))
        };
        rounded(dc, layout.leave, pill, btn_fill, btn_outline);
        text(
            dc,
            layout.leave,
            action,
            if primary {
                "返回设备"
            } else if matches!(phase, Phase::Reconnecting) {
                "取消重连"
            } else {
                "取消连接"
            },
            btn_ink,
            DT_CENTER,
        );
    };
    // Keep the previous card pixels visible until the replacement is ready.
    // A timer tick must not expose the canvas between clearing and redrawing the card.
    let saved = SaveDC(dc);
    if saved != 0 {
        ExcludeClipRect(
            dc,
            layout.card.left,
            layout.card.top,
            layout.card.right,
            layout.card.bottom,
        );
    }
    fill(dc, viewport, colors.canvas);
    if saved != 0 {
        RestoreDC(dc, saved);
    }
    if !buffered(dc, layout.card, &draw) {
        draw(dc);
    }
}

unsafe fn buffered(dc: HDC, area: RECT, draw: &impl Fn(HDC)) -> bool {
    let memory = CreateCompatibleDC(dc);
    if memory.is_null() {
        return false;
    }
    let width = area.right - area.left;
    let height = area.bottom - area.top;
    let bitmap = CreateCompatibleBitmap(dc, width, height);
    let mut result = false;
    if !bitmap.is_null() {
        let previous = SelectObject(memory, bitmap);
        if !previous.is_null() {
            if SetWindowOrgEx(memory, area.left, area.top, null_mut()) != 0 {
                draw(memory);
                result = BitBlt(
                    dc, area.left, area.top, width, height, memory, area.left, area.top, SRCCOPY,
                ) != 0;
            }
            SelectObject(memory, previous);
        }
        DeleteObject(bitmap);
    }
    DeleteDC(memory);
    result
}

unsafe fn paragraph(dc: HDC, mut area: RECT, font: HFONT, value: &str, color: u32, center: bool) {
    if font.is_null() {
        return;
    }
    let value: Vec<u16> = value.encode_utf16().collect();
    let font = SelectObject(dc, font);
    let mode = SetBkMode(dc, TRANSPARENT as i32);
    let previous_color = SetTextColor(dc, color);
    let format = DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL;
    if center {
        let mut measured = area;
        DrawTextW(
            dc,
            value.as_ptr(),
            value.len() as i32,
            &mut measured,
            format | DT_CALCRECT,
        );
        area.top += ((area.bottom - area.top - (measured.bottom - measured.top)) / 2).max(0);
    }
    DrawTextW(dc, value.as_ptr(), value.len() as i32, &mut area, format);
    SetTextColor(dc, previous_color);
    SetBkMode(dc, mode);
    SelectObject(dc, font);
}

#[cfg(test)]
mod tests;
