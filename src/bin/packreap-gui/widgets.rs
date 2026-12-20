use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Frame, Label, Margin, Painter, Pos2, Rect,
    Response, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};

use crate::theme;

pub fn bold(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(theme::font_bold(size))
        .color(color)
}

pub fn regular(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(theme::font_regular(size))
        .color(color)
}

pub fn group_digits(value: usize) -> String {
    let raw = value.to_string();
    let mut out = String::with_capacity(raw.len() + raw.len() / 3);
    for (index, ch) in raw.chars().enumerate() {
        if index > 0 && (raw.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn elapsed_label(seconds: f64) -> String {
    format!("{seconds:.2}s")
}

pub fn elide(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    if max_chars <= 1 {
        return "…".to_string();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

pub fn card_frame() -> Frame {
    Frame::new()
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(16))
        .shadow(theme::card_shadow())
}

/// Full-width card that stretches to the available height of its parent.
pub fn card_fill<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let avail_w = ui.available_width();
    let avail_h = ui.available_height();
    card_frame()
        .show(ui, |ui| {
            ui.set_min_width((avail_w - 34.0).max(0.0));
            if avail_h.is_finite() && avail_h > 80.0 {
                ui.set_min_height((avail_h - 36.0).max(0.0));
            }
            add_contents(ui)
        })
        .inner
}

pub fn section_label(ui: &mut Ui, text: &str) {
    ui.add(Label::new(bold(text, 10.5, theme::MUTED)));
}

pub fn caption(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(Label::new(regular(text, 11.0, color)).wrap());
}

pub fn text_field(ui: &mut Ui, value: &mut String, hint: &str, multiline: bool) -> Response {
    let width = ui.available_width();
    let edit = if multiline {
        TextEdit::multiline(value).desired_rows(2)
    } else {
        TextEdit::singleline(value)
    };
    ui.add(
        edit.hint_text(regular(hint, 12.0, theme::FAINT))
            .desired_width(width)
            .margin(Margin::symmetric(10, 7))
            .font(theme::font_regular(13.0))
            .text_color(theme::TEXT)
            .background_color(theme::SURFACE),
    )
}

/// A pill segmented control. Returns `true` when the selection changed.
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut Ui,
    id_salt: &str,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, CornerRadius::same(9), theme::SURFACE_SOFT);

    let count = options.len() as f32;
    let seg_width = rect.width() / count;
    let mut changed = false;

    for (index, (option, label)) in options.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(rect.left() + seg_width * index as f32, rect.top()),
            Vec2::new(seg_width, rect.height()),
        )
        .shrink(3.0);
        let response = ui
            .interact(
                seg_rect,
                ui.scope_id().with((id_salt, index)),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        let selected = *value == *option;
        if selected {
            painter.rect(
                seg_rect,
                CornerRadius::same(7),
                theme::SURFACE,
                Stroke::new(1.0, theme::BORDER),
                StrokeKind::Inside,
            );
        } else if response.hovered() {
            painter.rect_filled(
                seg_rect,
                CornerRadius::same(7),
                Color32::from_rgb(0xEC, 0xEF, 0xF4),
            );
        }
        let (font, color) = if selected {
            (theme::font_bold(13.0), theme::ACCENT)
        } else {
            (theme::font_regular(13.0), theme::MUTED)
        };
        painter.text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            *label,
            font,
            color,
        );

        if response.clicked() && !selected {
            *value = *option;
            changed = true;
            // The earlier segments were already painted with the old value;
            // schedule a frame so the selected pill moves immediately.
            ui.ctx().request_repaint();
        }
    }

    changed
}

pub fn progress_bar(ui: &mut Ui, ratio: f32, color: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 5.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        CornerRadius::same(3),
        Color32::from_rgb(0xE6, 0xEB, 0xF1),
    );
    let ratio = ratio.clamp(0.0, 1.0);
    if ratio > 0.0 {
        let filled = (width * ratio).max(4.0).min(width);
        let fill_rect = Rect::from_min_size(rect.min, Vec2::new(filled, rect.height()));
        painter.rect_filled(fill_rect, CornerRadius::same(3), color);
    }
}

pub fn indeterminate_bar(ui: &mut Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 5.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        CornerRadius::same(3),
        Color32::from_rgb(0xE6, 0xEB, 0xF1),
    );
    let t = (ui.input(|i| i.time) as f32 * 0.55).fract();
    let segment = width * 0.3;
    let left = rect.left() + t * (width - segment);
    let fill_rect = Rect::from_min_size(
        Pos2::new(left, rect.top()),
        Vec2::new(segment, rect.height()),
    );
    painter.rect_filled(fill_rect, CornerRadius::same(3), theme::ACCENT);
}

pub fn primary_button(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    let width = ui.available_width();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 42.0), sense);
    let response = response.on_hover_cursor(if enabled {
        CursorIcon::PointingHand
    } else {
        CursorIcon::Default
    });
    let painter = ui.painter().clone();
    let fill = if !enabled {
        Color32::from_rgb(0x9D, 0xC5, 0xC1)
    } else if response.is_pointer_button_down_on() {
        theme::ACCENT_PRESSED
    } else if response.hovered() {
        theme::ACCENT_HOVER
    } else {
        theme::ACCENT
    };
    painter.rect_filled(rect, CornerRadius::same(10), fill);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::font_bold(14.0),
        Color32::WHITE,
    );
    enabled && response.clicked()
}

pub fn secondary_button(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    let button = egui::Button::new(regular(label, 12.5, theme::TEXT))
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 31.0));
    ui.add_enabled(enabled, button).clicked()
}

pub fn toggle(ui: &mut Ui, title: &str, hint: &str, value: &mut bool) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 42.0), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let painter = ui.painter().clone();

    if response.hovered() {
        painter.rect_filled(rect, CornerRadius::same(8), theme::SURFACE_SOFT);
    }

    let changed = response.clicked();
    if changed {
        *value = !*value;
    }

    painter.text(
        Pos2::new(rect.left() + 4.0, rect.center().y - 7.0),
        Align2::LEFT_CENTER,
        title,
        theme::font_regular(13.5),
        theme::TEXT,
    );
    painter.text(
        Pos2::new(rect.left() + 4.0, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        hint,
        theme::font_regular(10.0),
        theme::MUTED,
    );

    let switch_rect = Rect::from_center_size(
        Pos2::new(rect.right() - 21.0, rect.center().y),
        Vec2::new(38.0, 22.0),
    );
    let track = if *value {
        theme::ACCENT
    } else {
        Color32::from_rgb(0xCB, 0xD5, 0xE1)
    };
    painter.rect_filled(switch_rect, CornerRadius::same(11), track);
    let knob_x = if *value {
        switch_rect.right() - 11.0
    } else {
        switch_rect.left() + 11.0
    };
    painter.circle_filled(
        Pos2::new(knob_x, switch_rect.center().y),
        7.5,
        Color32::WHITE,
    );

    changed
}

pub fn chip(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) -> Response {
    let painter = ui.painter().clone();
    let galley = painter.layout_no_wrap(text.to_owned(), theme::font_regular(10.5), fg);
    let size = Vec2::new(galley.size().x + 14.0, galley.size().y + 4.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    painter.rect_filled(rect, CornerRadius::same(6), bg);
    painter.galley(
        Pos2::new(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        fg,
    );
    response
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Success,
    Warn,
    Error,
}

impl Tone {
    fn colors(self) -> (Color32, Color32) {
        match self {
            Tone::Success => (theme::SUCCESS, theme::SUCCESS_SOFT),
            Tone::Warn => (theme::WARN, theme::WARN_SOFT),
            Tone::Error => (theme::ERROR, theme::ERROR_SOFT),
        }
    }
}

pub fn banner(ui: &mut Ui, tone: Tone, title: &str, message: &str) {
    let (fg, bg) = tone.colors();
    let avail_w = ui.available_width();
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_width((avail_w - 26.0).max(0.0));
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 4.0, fg);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.add(Label::new(bold(title, 13.0, fg)));
                    ui.add(Label::new(regular(message, 12.0, theme::TEXT)).wrap());
                });
            });
        });
}

#[derive(Clone, Copy)]
pub enum NavIcon {
    Pack,
    Clean,
    Check,
    Graph,
}

pub fn paint_icon(painter: &Painter, rect: Rect, icon: NavIcon, color: Color32) {
    let w = rect.width();
    let h = rect.height();
    let x = rect.left();
    let y = rect.top();
    let stroke = Stroke::new((w * 0.11).clamp(1.4, 2.0), color);
    match icon {
        NavIcon::Pack => {
            let tab = Rect::from_min_size(Pos2::new(x, y + h * 0.2), Vec2::new(w * 0.44, h * 0.2));
            painter.rect_filled(tab, CornerRadius::same(1), color);
            let body =
                Rect::from_min_max(Pos2::new(x, y + h * 0.32), Pos2::new(x + w, y + h * 0.9));
            painter.rect_stroke(body, CornerRadius::same(2), stroke, StrokeKind::Inside);
        }
        NavIcon::Clean => {
            let lid_y = y + h * 0.28;
            painter.line_segment(
                [
                    Pos2::new(x + w * 0.12, lid_y),
                    Pos2::new(x + w * 0.88, lid_y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(x + w * 0.38, y + h * 0.17),
                    Pos2::new(x + w * 0.62, y + h * 0.17),
                ],
                stroke,
            );
            let body = Rect::from_min_max(
                Pos2::new(x + w * 0.2, y + h * 0.38),
                Pos2::new(x + w * 0.8, y + h * 0.9),
            );
            painter.rect_stroke(body, CornerRadius::same(2), stroke, StrokeKind::Inside);
            let inner = Stroke::new(stroke.width * 0.8, color);
            painter.line_segment(
                [
                    Pos2::new(x + w * 0.4, y + h * 0.52),
                    Pos2::new(x + w * 0.4, y + h * 0.76),
                ],
                inner,
            );
            painter.line_segment(
                [
                    Pos2::new(x + w * 0.6, y + h * 0.52),
                    Pos2::new(x + w * 0.6, y + h * 0.76),
                ],
                inner,
            );
        }
        NavIcon::Check => {
            let thick = Stroke::new((w * 0.14).clamp(1.8, 2.6), color);
            let first = Pos2::new(x + w * 0.14, y + h * 0.52);
            let elbow = Pos2::new(x + w * 0.4, y + h * 0.78);
            let second = Pos2::new(x + w * 0.88, y + h * 0.24);
            painter.line_segment([first, elbow], thick);
            painter.line_segment([elbow, second], thick);
        }
        NavIcon::Graph => {
            let top = Pos2::new(x + w * 0.5, y + h * 0.18);
            let left = Pos2::new(x + w * 0.16, y + h * 0.8);
            let right = Pos2::new(x + w * 0.84, y + h * 0.8);
            let line = Stroke::new((w * 0.08).clamp(1.2, 1.8), color);
            painter.line_segment([top, left], line);
            painter.line_segment([top, right], line);
            painter.line_segment([left, right], line);
            let r = (w * 0.13).clamp(1.8, 2.8);
            painter.circle_filled(top, r, color);
            painter.circle_filled(left, r, color);
            painter.circle_filled(right, r, color);
        }
    }
}

pub fn nav_item(
    ui: &mut Ui,
    icon: NavIcon,
    title: &str,
    caption: &str,
    active: bool,
    badge: Option<&str>,
) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 52.0), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let painter = ui.painter().clone();

    if active {
        painter.rect_filled(rect, CornerRadius::same(10), theme::ACCENT_SOFT);
        let bar = Rect::from_min_size(
            Pos2::new(rect.left(), rect.top() + 12.0),
            Vec2::new(3.0, rect.height() - 24.0),
        );
        painter.rect_filled(bar, CornerRadius::same(2), theme::ACCENT);
    } else if response.hovered() {
        painter.rect_filled(rect, CornerRadius::same(10), theme::SURFACE_SOFT);
    }

    let badge_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 32.0, rect.center().y),
        Vec2::splat(30.0),
    );
    let icon_bg = if active {
        theme::ACCENT
    } else {
        theme::SURFACE_SOFT
    };
    painter.rect_filled(badge_rect, CornerRadius::same(9), icon_bg);
    let icon_color = if active { Color32::WHITE } else { theme::MUTED };
    paint_icon(&painter, badge_rect.shrink(7.0), icon, icon_color);

    let text_x = badge_rect.right() + 10.0;
    painter.text(
        Pos2::new(text_x, rect.center().y - 8.0),
        Align2::LEFT_CENTER,
        title,
        if active {
            theme::font_bold(14.0)
        } else {
            theme::font_regular(14.0)
        },
        if active { theme::ACCENT } else { theme::TEXT },
    );
    painter.text(
        Pos2::new(text_x, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        caption,
        theme::font_regular(10.5),
        theme::MUTED,
    );

    if let Some(text) = badge {
        let galley =
            painter.layout_no_wrap(text.to_owned(), theme::font_regular(9.5), theme::MUTED);
        let pill_width = galley.size().x + 12.0;
        let pill_rect = Rect::from_min_size(
            Pos2::new(rect.right() - pill_width - 8.0, rect.top() + 8.0),
            Vec2::new(pill_width, 16.0),
        );
        if pill_rect.left() > text_x + 58.0 {
            painter.rect_filled(pill_rect, CornerRadius::same(8), theme::SURFACE_SOFT);
            painter.galley(
                Pos2::new(
                    pill_rect.center().x - galley.size().x / 2.0,
                    pill_rect.center().y - galley.size().y / 2.0,
                ),
                galley,
                theme::MUTED,
            );
        }
    }

    response.clicked()
}

pub fn drop_zone(ui: &mut Ui, folder_name: Option<&str>, dragging: bool) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 86.0), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let painter = ui.painter().clone();

    let hovered = response.hovered();
    let fill = if dragging || hovered {
        theme::ACCENT_SOFT
    } else {
        theme::SURFACE_SOFT
    };
    let border = if dragging || hovered {
        theme::ACCENT
    } else {
        Color32::from_rgb(0xD5, 0xDD, 0xE6)
    };
    painter.rect(
        rect,
        CornerRadius::same(12),
        fill,
        Stroke::new(if dragging { 1.5 } else { 1.0 }, border),
        StrokeKind::Inside,
    );

    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 34.0, rect.center().y),
        Vec2::splat(40.0),
    );
    painter.rect_filled(icon_rect, CornerRadius::same(11), theme::ACCENT_SOFT);
    paint_icon(
        &painter,
        icon_rect.shrink(10.0),
        NavIcon::Pack,
        theme::ACCENT,
    );

    let text_x = icon_rect.right() + 12.0;
    let max_width = (rect.right() - 12.0 - text_x).max(40.0);
    let max_chars = ((max_width / 7.6).floor() as usize).max(8);
    let (title, subtitle) = if dragging {
        (
            "Drop to set folder".to_string(),
            "Release to use this folder",
        )
    } else if let Some(name) = folder_name {
        (
            elide(name, max_chars),
            "Click to browse · drop a folder to replace",
        )
    } else {
        (
            "Drop a folder here".to_string(),
            "or click to browse for a folder",
        )
    };
    painter.text(
        Pos2::new(text_x, rect.center().y - 10.0),
        Align2::LEFT_CENTER,
        title,
        theme::font_bold(14.0),
        theme::TEXT,
    );
    painter.text(
        Pos2::new(text_x, rect.center().y + 10.0),
        Align2::LEFT_CENTER,
        subtitle,
        theme::font_regular(10.5),
        theme::MUTED,
    );

    response
}

pub struct StatCard<'a> {
    pub label: &'a str,
    pub value: String,
    pub sub: String,
    pub value_color: Color32,
    pub progress: Option<f32>,
}

pub fn stat_card(ui: &mut Ui, width: f32, height: f32, card: &StatCard<'_>) {
    card_frame().inner_margin(Margin::same(14)).show(ui, |ui| {
        ui.set_width((width - 30.0).max(40.0));
        ui.set_min_height((height - 30.0).max(40.0));
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.vertical(|ui| {
            ui.add(Label::new(regular(card.label, 11.5, theme::MUTED)));
            ui.add(Label::new(bold(card.value.clone(), 21.0, card.value_color)));
            ui.add(
                Label::new(regular(card.sub.clone(), 10.5, theme::MUTED))
                    .truncate()
                    .show_tooltip_when_elided(true),
            );
            if let Some(ratio) = card.progress {
                ui.add_space(4.0);
                progress_bar(ui, ratio, theme::ACCENT);
            }
        });
    });
}

pub fn sidebar_tip(ui: &mut Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 94.0), Sense::hover());
    let painter = ui.painter().clone();
    painter.rect(
        rect,
        CornerRadius::same(11),
        theme::SURFACE_SOFT,
        Stroke::new(1.0, theme::BORDER),
        StrokeKind::Inside,
    );
    painter.circle_filled(
        Pos2::new(rect.left() + 17.0, rect.top() + 21.0),
        3.5,
        theme::ACCENT,
    );
    painter.text(
        Pos2::new(rect.left() + 27.0, rect.top() + 21.0),
        Align2::LEFT_CENTER,
        "Local by design",
        theme::font_bold(12.0),
        theme::TEXT,
    );
    let body = "Packing and redaction run on this machine. Nothing is uploaded.";
    let galley = painter.layout(
        body.to_owned(),
        theme::font_regular(11.0),
        theme::MUTED,
        (rect.width() - 26.0).max(40.0),
    );
    painter.galley(
        Pos2::new(rect.left() + 13.0, rect.top() + 37.0),
        galley,
        theme::MUTED,
    );
}

pub fn mini_chip(ui: &mut Ui, label: &str, selected: bool) -> bool {
    let painter = ui.painter().clone();
    let (font, text_color) = if selected {
        (theme::font_bold(11.0), theme::ACCENT)
    } else {
        (theme::font_regular(11.0), theme::MUTED)
    };
    let galley = painter.layout_no_wrap(label.to_owned(), font, text_color);
    let size = Vec2::new(galley.size().x + 16.0, 26.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let fill = if selected {
        theme::ACCENT_SOFT
    } else if response.hovered() {
        Color32::from_rgb(0xEC, 0xEF, 0xF4)
    } else {
        theme::SURFACE_SOFT
    };
    let stroke = if selected {
        Stroke::new(1.0, theme::ACCENT)
    } else {
        Stroke::new(1.0, theme::BORDER)
    };
    painter.rect(
        rect,
        CornerRadius::same(7),
        fill,
        stroke,
        StrokeKind::Inside,
    );
    painter.galley(
        Pos2::new(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        text_color,
    );
    let clicked = response.clicked();
    if clicked {
        ui.ctx().request_repaint();
    }
    clicked
}

pub fn status_line(ui: &mut Ui, tone: Tone, text: &str) {
    let (fg, _) = tone.colors();
    ui.horizontal(|ui| {
        let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
        ui.painter().circle_filled(dot_rect.center(), 3.0, fg);
        ui.add(Label::new(regular(text, 11.5, fg)).wrap());
    });
}

pub fn icon_badge(ui: &mut Ui, size: f32, icon: NavIcon) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter().clone();
    painter.circle_filled(rect.center(), size / 2.0, theme::ACCENT_SOFT);
    paint_icon(&painter, rect.shrink(size * 0.28), icon, theme::ACCENT);
}

pub fn code_snippet(ui: &mut Ui, code: &str) {
    Frame::new()
        .fill(theme::SURFACE_SOFT)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.add(
                Label::new(
                    RichText::new(code)
                        .font(egui::FontId::new(12.0, egui::FontFamily::Monospace))
                        .color(theme::TEXT),
                )
                .selectable(true),
            );
        });
}

/// Bordered, scrollable monospace output panel used by the Graph and Check tabs.
pub fn code_panel(ui: &mut Ui, id_salt: &str, height: f32, text: &str) {
    let height = height.max(120.0);
    Frame::new()
        .fill(theme::BG)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width((ui.available_width() - 2.0).max(0.0));
            ui.set_min_height((height - 26.0).max(60.0));
            egui::ScrollArea::both()
                .id_salt(id_salt)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(text)
                                .font(egui::FontId::new(12.0, egui::FontFamily::Monospace))
                                .color(theme::TEXT),
                        )
                        .selectable(true)
                        .extend(),
                    );
                });
        });
}
