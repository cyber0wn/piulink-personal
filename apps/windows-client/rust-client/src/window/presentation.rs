use super::*;
use windows_sys::Win32::UI::{
    Controls::{ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED, ODT_BUTTON, ODT_LISTBOX},
    Input::KeyboardAndMouse::GetFocus,
};

pub(super) unsafe fn animations_enabled() -> bool {
    style::animations_enabled()
}

impl Window {
    pub(super) unsafe fn tick_connection_progress(&mut self) {
        if self.connection_banner
            && self.page == Page::Home
            && self.animate_connection
            && !self.cancelling_stream()
            && IsIconic(self.root) == 0
        {
            self.connection_tick = self.connection_tick.wrapping_add(1);
            let frame = Layout::read(self.root, self.fonts.dpi);
            let track = frame.connection_progress();
            if track.w >= 36 {
                InvalidateRect(self.root, &track.rect(frame.dpi), 0);
            }
        }
    }

    pub(super) unsafe fn paint(&self) {
        let brushes = self.brushes.borrow();
        let colors = brushes.colors;
        let frame = Layout::read(self.root, self.fonts.dpi);
        let focus_hwnd = GetFocus();
        let progress = (self.page == Page::Home && self.connection_banner)
            .then(|| frame.connection_progress());

        style::paint_buffered(self.root, |dc, paint| {
            if let Some(track) = progress.filter(|track| track.w >= 36) {
                let track = track.rect(frame.dpi);
                if paint.rcPaint.left >= track.left
                    && paint.rcPaint.right <= track.right
                    && paint.rcPaint.top >= track.top
                    && paint.rcPaint.bottom <= track.bottom
                {
                    draw_connection_progress(dc, track, self.connection_tick, &brushes);
                    return;
                }
            }

            let Layout {
                dpi,
                width,
                height,
                rail,
                main,
                body,
            } = frame;
            let px = |v: i32| v * dpi / 96;
            let rect = |x, y, w, h| Bounds::new(x, y, w, h).rect(dpi);
            let card_box = |b: Bounds, radius: i32, fill, border: Option<u32>| {
                let rc = b.rect(dpi);
                style::rounded(dc, rc, px(radius), fill, border);
                if colors.dark && !colors.high_contrast {
                    let spec = style::rgb(62, 66, 77);
                    let inset = px(radius).max(px(12));
                    if rc.right - rc.left > inset * 2 + 4 {
                        style::stroke(
                            dc,
                            (rc.left + inset, rc.top),
                            (rc.right - inset, rc.top),
                            1,
                            spec,
                        );
                    }
                }
            };

            FillRect(dc, &paint.rcPaint, brushes.canvas);
            FillRect(dc, &rect(0, 0, rail, height), brushes.rail);
            style::stroke(
                dc,
                (px(rail) - 1, 0),
                (px(rail) - 1, px(height)),
                1,
                colors.border,
            );

            // Sliding Left-Rail Pill (bridges the gap between HOME and SETTINGS seamlessly)
            let pill_alpha = self.rail_pill_alpha.pos.clamp(0.0, 1.0);
            if pill_alpha > 0.05 {
                let pill_col = style::lerp_color(colors.rail, colors.selected, pill_alpha);
                let pill_top = (self.rail_pill_y.pos * dpi as f32 / 96.0).round() as i32;
                let pill_rc = RECT {
                    left: px(16),
                    top: pill_top,
                    right: px(rail - 16),
                    bottom: pill_top + px(39),
                };
                style::rounded(dc, pill_rc, px(39), pill_col, Some(colors.border));
            }

            // Brand Lockup
            let brand = rect(22, 22, 34, 34);
            style::rounded(dc, brand, px(11), colors.accent, None);
            style::monitor(
                dc,
                Bounds::new(29, 29, 20, 13),
                dpi,
                colors.accent,
                colors.on_accent,
            );
            style::label(
                dc,
                rect(66, 22, rail - 82, 34),
                "PiuLink",
                self.fonts.emphasis,
                colors.rail_text,
                DT_LEFT,
            );
            style::stroke(
                dc,
                (px(20), px(171)),
                (px(rail - 20), px(171)),
                1,
                style::hairline_color(colors),
            );
            if self.visible.is_empty() {
                style::label(
                    dc,
                    rect(24, 228, rail - 48, 24),
                    "暂无已存设备",
                    self.fonts.body,
                    colors.rail_muted,
                    DT_LEFT,
                );
            }

            match self.page {
                Page::Home => {
                    // ========================================================
                    // Left Bento Card: 「这台电脑 · 允许远程连接」 Wallet Pass
                    // ========================================================
                    let lb = frame.home_left_bento();
                    let pass_rim = if self.local_host.approval_id.is_some() {
                        style::AMBER_WARN
                    } else {
                        colors.border
                    };
                    card_box(lb, 20, colors.card, Some(pass_rim));

                    // Refined Titanium icon squircle + PC glyph
                    let ring_active = self.local_host.ready;
                    let ring_bg = if self.local_host.approval_id.is_some() {
                        if colors.dark {
                            style::AMBER_PILL_DARK
                        } else {
                            style::AMBER_PILL_LIGHT
                        }
                    } else if ring_active {
                        if colors.dark {
                            style::rgb(38, 41, 49)
                        } else {
                            colors.selected
                        }
                    } else {
                        colors.rail_light
                    };
                    let ring_fg = if self.local_host.approval_id.is_some() {
                        style::AMBER_WARN
                    } else if ring_active {
                        colors.accent
                    } else {
                        colors.muted
                    };
                    style::rounded(
                        dc,
                        rect(lb.x + 16, lb.y + 16, 36, 36),
                        px(12),
                        ring_bg,
                        Some(ring_fg),
                    );
                    style::monitor(
                        dc,
                        Bounds::new(lb.x + 25, lb.y + 24, 18, 12),
                        dpi,
                        ring_bg,
                        ring_fg,
                    );

                    style::label(
                        dc,
                        rect(lb.x + 60, lb.y + 14, lb.w - 74, 20),
                        "这台电脑 · 允许远程连接",
                        self.fonts.section,
                        colors.ink,
                        DT_LEFT,
                    );

                    let (pill_bg, pill_fg, pill_text) = if self.local_host.approval_id.is_some() {
                        (
                            if colors.dark {
                                style::AMBER_PILL_DARK
                            } else {
                                style::AMBER_PILL_LIGHT
                            },
                            style::AMBER_WARN,
                            "有设备请求连接",
                        )
                    } else if self.local_host.ready && self.local_host.link.is_some() {
                        (colors.online_pill, colors.online, "允许连接 · 连接码就绪")
                    } else if self.local_host.ready && self.local_host.enabled {
                        (colors.online_pill, colors.online, "允许连接 · 正在生成码")
                    } else if self.local_host.ready {
                        (colors.online_pill, colors.online, "允许连接 · 接收就绪")
                    } else if self.local_host.installed {
                        (colors.rail_light, colors.muted, "正在唤醒接收服务")
                    } else {
                        (colors.rail_light, colors.muted, "本机被控名片")
                    };
                    let pill_w = (lb.w - 76).clamp(96, 158);
                    style::status_pill(
                        dc,
                        rect(lb.x + 60, lb.y + 35, pill_w, 20),
                        dpi,
                        self.fonts.small,
                        pill_bg,
                        pill_fg,
                        None,
                        pill_text,
                    );

                    // Prominent Computer Name + Helper Subtitle
                    style::label(
                        dc,
                        rect(lb.x + 18, lb.y + 68, lb.w - 36, 30),
                        &self.computer_name,
                        self.fonts.title,
                        colors.ink,
                        DT_LEFT,
                    );
                    let helper_line = if let Some(req) = &self.local_host.approval_label {
                        format!("待批准请求：{}", field_text(req, 42))
                    } else if self.local_host.installed {
                        "局域网自动发现 · 跨网复制连接码或扫码直连".to_owned()
                    } else {
                        "安装完整整合版后，手机与电脑即可远控此电脑".to_owned()
                    };
                    style::label(
                        dc,
                        rect(lb.x + 18, lb.y + 101, lb.w - 36, 20),
                        &helper_line,
                        self.fonts.small,
                        colors.muted,
                        DT_LEFT,
                    );
                    style::stroke(
                        dc,
                        (px(lb.x + 16), px(lb.y + 132)),
                        (px(lb.x + lb.w - 16), px(lb.y + 132)),
                        1,
                        style::hairline_color(colors),
                    );

                    // ========================================================
                    // Right Bento Card: 「连接其他设备」 Remote Hero Card
                    // ========================================================
                    let rb = frame.home_right_bento();
                    card_box(rb, 20, colors.hero, Some(colors.border));
                    style::label(
                        dc,
                        rect(rb.x + 20, rb.y + 14, 110, 20),
                        "连接其他设备",
                        self.fonts.section,
                        colors.muted,
                        DT_LEFT,
                    );

                    if let Some(current) = self.selected() {
                        let badge = rect(rb.x + 126, rb.y + 14, 62, 20);
                        if self.is_device_online(current) {
                            style::online_pill(dc, badge, dpi, self.fonts.small, colors, "在线");
                        } else {
                            style::rounded(
                                dc,
                                badge,
                                px(20),
                                colors.rail_light,
                                Some(colors.border),
                            );
                            style::label(
                                dc,
                                badge,
                                "已保存",
                                self.fonts.small,
                                colors.muted,
                                DT_CENTER,
                            );
                        }
                    }

                    if rb.w >= 360 {
                        let art_x = rb.x + rb.w - 92;
                        let art_y = rb.y + 16;
                        let tile_fill = if colors.dark {
                            colors.rail_light
                        } else {
                            colors.canvas
                        };
                        style::rounded(
                            dc,
                            rect(art_x, art_y, 74, 68),
                            px(14),
                            tile_fill,
                            Some(colors.border),
                        );
                        style::monitor(
                            dc,
                            Bounds::new(art_x + 14, art_y + 14, 46, 30),
                            dpi,
                            tile_fill,
                            colors.accent,
                        );
                    }

                    if let Some(track) = progress.filter(|track| track.w >= 36) {
                        draw_connection_progress(dc, track.rect(dpi), self.connection_tick, &brushes);
                    }

                    // ========================================================
                    // Lower Stage: Remote Applications + Search Capsule
                    // ========================================================
                    let apps_y = history::home_apps_y(!self.recent_targets.is_empty());
                    card_box(
                        Bounds::new(main, apps_y, body, (height - apps_y - 56).max(90)),
                        20,
                        colors.card,
                        Some(colors.border),
                    );
                    if let Some(search_cap) = frame.app_search_capsule(apps_y) {
                        style::input_capsule(
                            dc,
                            search_cap.rect(dpi),
                            dpi,
                            colors,
                            focus_hwnd == self.controls.app_search,
                        );
                    }
                    if self.app_rows.is_empty() {
                        style::label(
                            dc,
                            rect(main + 22, apps_y + 58, body - 44, 26),
                            self.empty_apps_hint(),
                            self.fonts.body,
                            colors.muted,
                            DT_LEFT,
                        );
                    }
                }
                Page::Settings => {
                    let left_s = frame.settings_left_studio();
                    let right_s = frame.settings_right_studio();
                    let mid_s = frame.settings_middle_studio();

                    card_box(left_s, 18, colors.card, Some(colors.border));
                    card_box(right_s, 18, colors.card, Some(colors.border));
                    card_box(mid_s, 18, colors.card, Some(colors.border));

                    // Hairlines inside Studio Cards
                    let hl = style::hairline_color(colors);
                    style::stroke(
                        dc,
                        (px(left_s.x + 18), px(left_s.y + 103)),
                        (px(left_s.x + left_s.w - 18), px(left_s.y + 103)),
                        1,
                        hl,
                    );
                    style::label(
                        dc,
                        rect(right_s.x + 18, right_s.y + 10, right_s.w - 36, 20),
                        "编码与码率策略",
                        self.fonts.section,
                        colors.ink,
                        DT_LEFT,
                    );
                    style::stroke(
                        dc,
                        (px(mid_s.x + 18), px(mid_s.y + 49)),
                        (px(mid_s.x + mid_s.w - 18), px(mid_s.y + 49)),
                        1,
                        hl,
                    );

                    // Frosted Input Capsules for Resolution, FPS, and Bitrate
                    for (cap, edit_hwnd) in [
                        (frame.settings_resolution_capsule(), self.controls.resolution),
                        (frame.settings_fps_capsule(), self.controls.fps),
                        (frame.settings_bitrate_capsule(), self.controls.bitrate),
                    ] {
                        style::input_capsule(
                            dc,
                            cap.rect(dpi),
                            dpi,
                            colors,
                            focus_hwnd == edit_hwnd,
                        );
                    }
                }
                Page::Add => {
                    card_box(
                        Bounds::new(main, 108, body, 276),
                        20,
                        colors.card,
                        Some(colors.border),
                    );
                    for (cap, edit_hwnd) in [
                        (frame.add_name_capsule(), self.controls.add_name),
                        (frame.add_address_capsule(), self.controls.add_address),
                    ] {
                        style::input_capsule(
                            dc,
                            cap.rect(dpi),
                            dpi,
                            colors,
                            focus_hwnd == edit_hwnd,
                        );
                    }
                }
            }

            let footer_y = height - 50;
            style::stroke(
                dc,
                (px(main), px(footer_y)),
                (px(width - 28), px(footer_y)),
                1,
                style::hairline_color(colors),
            );
        });
    }

    pub(super) unsafe fn draw_item(&self, item: &DRAWITEMSTRUCT) -> bool {
        let brushes = self.brushes.borrow();
        let colors = brushes.colors;
        if item.CtlType == ODT_BUTTON {
            let id = item.CtlID as u16;
            let dpi = self.fonts.dpi;
            let px = |v| v * dpi / 96;
            let (hover, press) = style::controls::button_motion(item.hwndItem);
            let connect_cancel = id == CANCEL && self.connection_banner && self.page == Page::Home;
            let disconnect_stream = id == CANCEL && self.stream.is_some();

            // Seamless Sliding Left-Rail Pill for HOME & SETTINGS tabs
            if matches!(id, HOME | SETTINGS) {
                let btn_top_logical = if id == HOME { 78.0 } else { 121.0 };
                let pill_alpha = self.rail_pill_alpha.pos.clamp(0.0, 1.0);
                let pill_offset =
                    ((self.rail_pill_y.pos - btn_top_logical) * dpi as f32 / 96.0).round() as i32;
                let overlap = ((1.0 - (self.rail_pill_y.pos - btn_top_logical).abs() / 39.0)
                    * pill_alpha)
                    .clamp(0.0, 1.0);
                let active_tab = (id == HOME && self.page == Page::Home)
                    || (id == SETTINGS && self.page == Page::Settings);
                let label = get_text(item.hwndItem);
                let ink = style::lerp_color(
                    if hover > 0.1 {
                        colors.rail_text
                    } else {
                        colors.rail_muted
                    },
                    colors.on_selected,
                    overlap,
                );
                let font = if active_tab {
                    self.fonts.emphasis
                } else {
                    self.fonts.body
                };
                style::draw_item_buffered(item, |dc, rc| {
                    FillRect(dc, &rc, brushes.rail);
                    if hover > 0.02 && overlap < 0.2 {
                        let h_fill = style::lerp_color(colors.rail, colors.rail_light, hover * 0.65);
                        style::rounded(dc, rc, rc.bottom - rc.top, h_fill, None);
                    }
                    if pill_alpha > 0.05 {
                        let local_pill = RECT {
                            left: rc.left,
                            top: rc.top + pill_offset,
                            right: rc.right,
                            bottom: rc.bottom + pill_offset,
                        };
                        if local_pill.bottom > rc.top && local_pill.top < rc.bottom {
                            let pill_col =
                                style::lerp_color(colors.rail, colors.selected, pill_alpha);
                            style::rounded(
                                dc,
                                local_pill,
                                rc.bottom - rc.top,
                                pill_col,
                                Some(colors.border),
                            );
                        }
                    }
                    let mut text_rc = rc;
                    text_rc.left += px(16);
                    style::label(dc, text_rc, &label, font, ink, DT_LEFT);
                });
                return true;
            }

            let rail_button = matches!(id, LOAD | DISCOVER | COMPATIBILITY);
            let approval_ready = id == HOST && self.local_host.approval_id.is_some();
            let copy_done = id == COPY_LOCAL_INVITE && self.copied_feedback;
            let primary = matches!(
                id,
                STREAM | SELECTED_APP | SAVE | SAVE_SETTINGS | ADD | COPY_LOCAL_INVITE
            ) && !copy_done;
            let destructive = matches!(id, REMOVE | QUIT_REMOTE) || disconnect_stream;
            let active_filter = (id == APPS_ALL && self.app_view == AppView::All)
                || (id == APPS_RECENT && self.app_view == AppView::Recent)
                || (id == APPS_FAVORITES && self.app_view == AppView::Favorites);
            let preset = preset_index(id);
            let active_preset = preset.is_some_and(|(resolution, index)| {
                if resolution {
                    get_text(self.controls.resolution).trim() == RESOLUTION_PRESETS[index].1
                } else {
                    get_text(self.controls.fps).trim() == FPS_PRESETS[index]
                }
            }) || (id == MORE_RESOLUTIONS && {
                let current = get_text(self.controls.resolution);
                let trimmed = current.trim();
                !trimmed.is_empty()
                    && !RESOLUTION_PRESETS
                        .iter()
                        .any(|&(_, spec)| spec.eq_ignore_ascii_case(trimmed))
            });
            let hero_button = matches!(
                id,
                STREAM
                    | FILE_TRANSFER
                    | DEVICE_SSH
                    | WAKE
                    | EDIT_DEVICE
                    | DEVICE_ROUTES
                    | QUIT_REMOTE
            ) || connect_cancel;
            let on_card = preset.is_some()
                || matches!(
                    id,
                    MORE_RESOLUTIONS
                        | COPY_LOCAL_INVITE
                        | SHOW_LOCAL_QR
                        | HOST
                        | SAVE
                        | IMPORT_QR
                        | REMOVE
                        | LOAD_APPS
                        | SELECTED_APP
                        | APPS_ALL
                        | APPS_RECENT
                        | APPS_FAVORITES
                        | APP_FAVORITE
                        | LOAD_DISPLAYS
                        | KEY_MAPPINGS
                        | ADVANCED_PROFILE
                );

            let background = if rail_button {
                brushes.rail
            } else if hero_button {
                brushes.hero
            } else if on_card {
                brushes.card
            } else {
                brushes.canvas
            };

            let pressed = (item.itemState & ODS_SELECTED != 0) || press > 0.4;
            let disabled = item.itemState & ODS_DISABLED != 0;
            let frosted_secondary = colors.rail_light;

            let (base_fill, mut color, line) = if copy_done || approval_ready {
                (colors.online_pill, colors.online, Some(colors.online))
            } else if id == FILE_TRANSFER && self.file_receiver.is_some() {
                (colors.online_pill, colors.online, Some(colors.online))
            } else if rail_button {
                (colors.rail_light, colors.rail_text, Some(colors.border))
            } else if destructive {
                (colors.danger_pill, colors.danger, Some(colors.border))
            } else if primary {
                (colors.accent, colors.on_accent, None)
            } else if active_preset {
                (colors.accent, colors.on_accent, None)
            } else if active_filter {
                (colors.selected, colors.on_selected, Some(colors.border))
            } else if hero_button || on_card {
                (frosted_secondary, colors.ink, Some(colors.border))
            } else {
                (colors.card, colors.ink, Some(colors.border))
            };

            let fill = if disabled {
                if primary {
                    colors.selected
                } else {
                    style::lerp_color(base_fill, colors.canvas, 0.35)
                }
            } else if pressed {
                colors.selected
            } else if hover > 0.01 {
                style::brighten(
                    base_fill,
                    if primary || active_preset { -10 } else { 8 } * (hover * 100.0) as i32 / 100,
                )
            } else {
                base_fill
            };

            if disabled {
                color = colors.muted;
            } else if pressed && !(primary || active_preset) {
                color = colors.on_selected;
            }

            let press_amt = if item.itemState & ODS_SELECTED != 0 {
                press.max(1.0)
            } else {
                press
            };
            let label = if id == STREAM && self.visible.is_empty() {
                "添加设备".into()
            } else {
                get_text(item.hwndItem)
            };
            let alignment = if matches!(id, DISCOVER | COMPATIBILITY) {
                DT_LEFT
            } else {
                DT_CENTER
            };
            let font = if primary || active_preset || active_filter {
                self.fonts.emphasis
            } else if matches!(id, WAKE | EDIT_DEVICE | DEVICE_ROUTES | QUIT_REMOTE)
                || preset.is_some()
            {
                self.fonts.small
            } else {
                self.fonts.body
            };

            style::draw_item_buffered(item, |dc, rc| {
                FillRect(dc, &rc, background);
                let squished = style::controls::squish_rect(rc, press_amt, dpi);
                let radius = (squished.bottom - squished.top).max(2);
                style::rounded(dc, squished, radius, fill, line);
                let mut text_rc = squished;
                if matches!(id, DISCOVER | COMPATIBILITY) {
                    text_rc.left += px(15);
                }
                style::label(dc, text_rc, &label, font, color, alignment);
                if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
                    let mut focus = squished;
                    InflateRect(&mut focus, -4, -4);
                    DrawFocusRect(dc, &focus);
                }
            });
            return true;
        }

        if item.CtlType != ODT_LISTBOX || item.itemID == u32::MAX {
            return false;
        }
        let dpi = self.fonts.dpi;
        let px = |value| value * dpi / 96;
        let selected = item.itemState & ODS_SELECTED != 0;

        if item.CtlID == DEVICES as u32 {
            let Some(device) = self.visible.get(item.itemID as usize) else {
                return false;
            };
            let online = self.is_device_online(device);
            style::draw_item_buffered(item, |dc, rect| {
                FillRect(dc, &rect, brushes.rail);
                let card = RECT {
                    bottom: rect.bottom - px(6),
                    ..rect
                };
                let (card_fill, card_border) = if selected {
                    (colors.selected, Some(colors.border))
                } else if colors.dark {
                    (colors.rail_light, None)
                } else {
                    (colors.card, Some(colors.border))
                };
                style::rounded(dc, card, px(14), card_fill, card_border);
                let icon = RECT {
                    left: card.left + px(10),
                    top: card.top + px(10),
                    right: card.left + px(42),
                    bottom: card.top + px(42),
                };
                style::rounded(
                    dc,
                    icon,
                    px(10),
                    if selected {
                        colors.accent
                    } else {
                        colors.canvas
                    },
                    None,
                );
                let glyph = if selected {
                    colors.on_accent
                } else {
                    colors.rail_muted
                };
                let icon_rect = RECT {
                    left: icon.left + px(7),
                    right: icon.right - px(7),
                    top: icon.top + px(8),
                    bottom: icon.bottom - px(9),
                };
                style::rounded(dc, icon_rect, px(3), glyph, None);
                style::stroke(
                    dc,
                    (icon.left + px(12), icon.bottom - px(6)),
                    (icon.right - px(12), icon.bottom - px(6)),
                    1,
                    glyph,
                );
                let title_right = if online {
                    card.right - px(58)
                } else {
                    card.right - px(10)
                };
                style::label(
                    dc,
                    RECT {
                        left: card.left + px(50),
                        top: card.top + px(7),
                        right: title_right,
                        bottom: card.top + px(29),
                    },
                    &device.name,
                    self.fonts.emphasis,
                    colors.rail_text,
                    DT_LEFT,
                );
                style::label(
                    dc,
                    RECT {
                        left: card.left + px(50),
                        top: card.top + px(28),
                        right: card.right - px(10),
                        bottom: card.top + px(47),
                    },
                    safe_address(&device.address),
                    self.fonts.small,
                    colors.rail_muted,
                    DT_LEFT,
                );
                if online {
                    let pill = RECT {
                        left: card.right - px(54),
                        top: card.top + px(9),
                        right: card.right - px(8),
                        bottom: card.top + px(27),
                    };
                    style::online_pill(dc, pill, dpi, self.fonts.small, colors, "在线");
                }
                if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
                    let mut focus = rect;
                    InflateRect(&mut focus, -3, -3);
                    DrawFocusRect(dc, &focus);
                }
            });
        } else if let Some(app) = self.app_rows.get(item.itemID as usize) {
            let favorite = self.app_is_favorite(app);
            style::draw_item_buffered(item, |dc, rect| {
                FillRect(dc, &rect, brushes.card);
                if selected {
                    style::rounded(dc, rect, px(10), colors.selected, Some(colors.border));
                }
                let label = RECT {
                    left: rect.left + px(14),
                    right: rect.right - px(if favorite { 36 } else { 10 }),
                    ..rect
                };
                let text_color = if selected {
                    colors.on_selected
                } else {
                    colors.ink
                };
                style::label(dc, label, &app.name, self.fonts.body, text_color, DT_LEFT);
                if favorite {
                    style::label(
                        dc,
                        RECT {
                            left: rect.right - px(33),
                            right: rect.right - px(7),
                            ..rect
                        },
                        "★",
                        self.fonts.body,
                        colors.online,
                        DT_CENTER,
                    );
                }
                if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
                    let mut focus = rect;
                    InflateRect(&mut focus, -3, -3);
                    DrawFocusRect(dc, &focus);
                }
            });
        }
        true
    }
}

unsafe fn draw_connection_progress(dc: HDC, track: RECT, tick: u8, brushes: &Brushes) {
    let colors = brushes.colors;
    let height = track.bottom - track.top;
    let width = track.right - track.left;
    let moving_width = width / 4;
    let step = i32::from(tick) % 16;
    let offset = (width - moving_width) * step.min(16 - step) / 8;
    let marker = RECT {
        left: track.left + offset,
        right: track.left + offset + moving_width,
        ..track
    };
    FillRect(dc, &track, brushes.hero);
    let outline = colors.high_contrast.then_some(colors.border);
    style::rounded(dc, track, height, colors.selected, outline);
    style::rounded(dc, marker, height, colors.online, outline);
}

pub(super) unsafe fn control_color(
    brushes: &Brushes,
    message: u32,
    dc: HDC,
    handle: HWND,
) -> HBRUSH {
    let colors = brushes.colors;
    if message == WM_CTLCOLOREDIT {
        SetTextColor(dc, colors.ink);
        SetBkColor(dc, colors.rail_light);
        return brushes.field;
    }
    let id = GetDlgCtrlID(handle) as u16;
    let mut class_buf = [0u16; 16];
    let clen = GetClassNameW(handle, class_buf.as_mut_ptr(), class_buf.len() as i32).max(0) as usize;
    let is_checkbox = String::from_utf16_lossy(&class_buf[..clen]).eq_ignore_ascii_case("Button")
        && (GetWindowLongW(handle, GWL_STYLE) as u32 & 0x0f) == BS_AUTOCHECKBOX as u32;

    let (text, background, brush) = if is_checkbox {
        // Control-Center Bento feature tiles sit directly on the canvas grid
        (colors.ink, colors.canvas, brushes.canvas)
    } else {
        match id {
            DEVICES | DEVICES_LABEL => (colors.rail_muted, colors.rail, brushes.rail),
            SELECTED_DEVICE => (colors.ink, colors.hero, brushes.hero),
            SELECTED_DETAIL => (colors.muted, colors.hero, brushes.hero),
            CONNECTION_HEADING => (
                if colors.high_contrast {
                    colors.ink
                } else {
                    colors.online
                },
                colors.hero,
                brushes.hero,
            ),
            CONNECTION_STATUS => (colors.muted, colors.hero, brushes.hero),
            TITLE => (colors.ink, colors.canvas, brushes.canvas),
            RECENT_DEVICES_LABEL | SUBTITLE | STATUS => {
                (colors.muted, colors.canvas, brushes.canvas)
            }
            _ => (colors.ink, colors.card, brushes.card),
        }
    };
    SetTextColor(dc, text);
    SetBkColor(dc, background);
    if message == WM_CTLCOLORSTATIC {
        SetBkMode(dc, TRANSPARENT as i32);
    }
    brush
}
