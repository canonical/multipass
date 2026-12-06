/*
 * Copyright (C) Canonical, Ltd.
 *
 * This program is free software; you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation; version 3.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <http://www.gnu.org/licenses/>.
 *
 */

use egui::{Color32, CornerRadius, Stroke};

pub const STATUS_PASS: Color32 = Color32::from_rgb(74, 222, 128);
pub const STATUS_FAIL: Color32 = Color32::from_rgb(248, 113, 113);
pub const STATUS_WARN: Color32 = Color32::from_rgb(251, 191, 36);
pub const STATUS_INFO: Color32 = Color32::from_rgb(96, 165, 250);
pub const STATUS_MUTED: Color32 = Color32::from_rgb(180, 192, 208);

pub fn secondary_text_color(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(195, 205, 218)
    } else {
        Color32::from_rgb(75, 85, 99)
    }
}

pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    let dark = ui.visuals().dark_mode;
    let (fg, fill) = if dark {
        (
            color,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 36),
        )
    } else {
        // Darken foreground slightly on light backgrounds for crisp readability.
        let fg = Color32::from_rgb(
            (u16::from(color.r()) * 65 / 100) as u8,
            (u16::from(color.g()) * 65 / 100) as u8,
            (u16::from(color.b()) * 65 / 100) as u8,
        );
        (
            fg,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 32),
        )
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, fg))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).color(fg).strong().size(11.5));
        });
}

pub fn card_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::group(ui.style())
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
}

pub fn selectable_card_frame(
    ui: &egui::Ui,
    selected: bool,
    border_override: Option<Color32>,
) -> egui::Frame {
    let visuals = ui.visuals();
    let stroke = if selected {
        Stroke::new(1.8_f32, visuals.selection.stroke.color)
    } else if let Some(col) = border_override {
        Stroke::new(1.2_f32, col)
    } else {
        visuals.widgets.noninteractive.bg_stroke
    };
    let fill = if selected {
        if visuals.dark_mode {
            Color32::from_rgb(36, 46, 62)
        } else {
            Color32::from_rgb(232, 240, 254)
        }
    } else {
        visuals.faint_bg_color
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(8))
}
