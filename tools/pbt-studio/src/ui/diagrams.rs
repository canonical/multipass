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

use crate::ui::theme;
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Stroke, Vec2};
use multipass_pbt::model::{LifecycleState, MultipassState, RawObservation};
use std::collections::{BTreeMap, BTreeSet};

/// Renders the 4-node abstract VM lifecycle diagram (`Absent`, `Running`, `Stopped`, `Suspended`)
/// with VM chips placed in their current state.
pub fn lifecycle_diagram(ui: &mut egui::Ui, title: &str, vms_by_state: &BTreeMap<String, String>) {
    let visuals = ui.visuals().clone();
    let border_subtle = visuals.widgets.noninteractive.bg_stroke.color;
    let text_primary = visuals.text_color();
    let text_secondary = visuals.weak_text_color();
    let canvas_fill = visuals.extreme_bg_color;
    let node_idle_fill = visuals.faint_bg_color;

    ui.label(egui::RichText::new(title).strong().size(12.0));
    let desired = Vec2::new(ui.available_width().max(260.0), 118.0);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect(
        rect,
        CornerRadius::same(6),
        canvas_fill,
        Stroke::new(1.0_f32, border_subtle),
        egui::StrokeKind::Inside,
    );

    let nodes = [
        ("Absent", theme::STATUS_MUTED),
        ("Running", theme::STATUS_PASS),
        ("Stopped", theme::STATUS_INFO),
        ("Suspended", theme::STATUS_WARN),
    ];

    let pad = 10.0;
    let gap = 10.0;
    let node_w = ((rect.width() - pad * 2.0 - gap * 3.0) / 4.0).max(52.0);
    let node_h = rect.height() - pad * 2.0;

    for (idx, (label, color)) in nodes.iter().enumerate() {
        let x = rect.left() + pad + (idx as f32) * (node_w + gap);
        let node_rect =
            Rect::from_min_size(Pos2::new(x, rect.top() + pad), Vec2::new(node_w, node_h));
        let matching_vms: Vec<&str> = vms_by_state
            .iter()
            .filter(|(_, state)| state.eq_ignore_ascii_case(label))
            .map(|(vm, _)| vm.as_str())
            .collect();

        let fill = if matching_vms.is_empty() {
            node_idle_fill
        } else {
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 28)
        };
        let stroke_color = if matching_vms.is_empty() {
            border_subtle
        } else {
            *color
        };

        painter.rect(
            node_rect,
            CornerRadius::same(6),
            fill,
            Stroke::new(1.2_f32, stroke_color),
            egui::StrokeKind::Inside,
        );

        painter.text(
            Pos2::new(node_rect.center().x, node_rect.top() + 14.0),
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(11.5),
            *color,
        );

        if matching_vms.is_empty() {
            painter.text(
                Pos2::new(node_rect.center().x, node_rect.center().y + 8.0),
                Align2::CENTER_CENTER,
                "—",
                FontId::proportional(11.0),
                text_secondary,
            );
        } else {
            for (v_idx, vm) in matching_vms.iter().take(3).enumerate() {
                let y = node_rect.top() + 34.0 + (v_idx as f32) * 20.0;
                let chip = Rect::from_center_size(
                    Pos2::new(node_rect.center().x, y),
                    Vec2::new((node_w - 12.0).max(36.0), 16.0),
                );
                painter.rect(
                    chip,
                    CornerRadius::same(3),
                    visuals.panel_fill,
                    Stroke::new(1.0_f32, *color),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    chip.center(),
                    Align2::CENTER_CENTER,
                    *vm,
                    FontId::monospace(10.5),
                    text_primary,
                );
            }
        }
    }
}

pub fn expected_state_map(state: &MultipassState) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (vm, info) in &state.vms {
        let s = match info.lifecycle {
            LifecycleState::Running => "Running",
            LifecycleState::Stopped => "Stopped",
            LifecycleState::Suspended => "Suspended",
        };
        map.insert(vm.clone(), s.to_string());
    }
    for deleted in &state.deleted_vms {
        map.insert(deleted.clone(), "Absent".to_string());
    }
    map
}

pub fn observed_state_map(raw: &RawObservation) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (vm, entry) in &raw.list_entries {
        map.insert(vm.clone(), entry.state.clone());
    }
    for (vm, is_missing) in &raw.deleted_info_missing {
        if *is_missing && !map.contains_key(vm) {
            map.insert(vm.clone(), "Absent".to_string());
        }
    }
    map
}

/// Renders a branching snapshot ancestry tree (`parent -> child`) for one VM.
///
/// `head_snapshot` is only shown when known (predicted model state); observed Multipass JSON
/// does not report an explicit head field, so callers pass `None` for observed trees.
pub fn snapshot_tree_diagram(
    ui: &mut egui::Ui,
    title: &str,
    parents: &BTreeMap<String, Option<String>>,
    head_snapshot: Option<&str>,
    mismatched_snaps: &BTreeSet<String>,
) {
    let visuals = ui.visuals().clone();
    let border_subtle = visuals.widgets.noninteractive.bg_stroke.color;
    let text_primary = visuals.text_color();
    let canvas_fill = visuals.extreme_bg_color;
    let node_fill = visuals.faint_bg_color;
    let head_accent = visuals.selection.stroke.color;

    ui.label(egui::RichText::new(title).strong().size(11.5));
    if parents.is_empty() {
        ui.label(
            egui::RichText::new("(no snapshots)")
                .italics()
                .weak()
                .size(11.5),
        );
        return;
    }

    let mut depths: BTreeMap<String, usize> = BTreeMap::new();
    for snap in parents.keys() {
        let mut depth = 0usize;
        let mut cur = snap.as_str();
        let mut guard = 0usize;
        while let Some(Some(parent)) = parents.get(cur) {
            depth += 1;
            cur = parent.as_str();
            guard += 1;
            if guard > parents.len() {
                break;
            }
        }
        depths.insert(snap.clone(), depth);
    }

    let mut by_depth: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (snap, d) in &depths {
        by_depth.entry(*d).or_default().push(snap.clone());
    }
    let max_lanes = by_depth.values().map(Vec::len).max().unwrap_or(1);
    let num_layers = by_depth.keys().copied().max().unwrap_or(0) + 1;

    let height = (max_lanes as f32 * 38.0 + 26.0).max(70.0);
    let desired = Vec2::new(ui.available_width().max(240.0), height);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect(
        rect,
        CornerRadius::same(6),
        canvas_fill,
        Stroke::new(1.0_f32, border_subtle),
        egui::StrokeKind::Inside,
    );

    let pad_x = 16.0;
    let pad_y = 14.0;
    let node_w = 78.0_f32
        .min(((rect.width() - pad_x * 2.0) / (num_layers as f32).max(1.0)) - 14.0)
        .max(48.0);
    let node_h = 26.0;
    let step_x = if num_layers <= 1 {
        0.0
    } else {
        (rect.width() - pad_x * 2.0 - node_w) / ((num_layers - 1) as f32)
    };

    let mut centers: BTreeMap<String, Pos2> = BTreeMap::new();
    for (layer, snaps) in &by_depth {
        let x = rect.left() + pad_x + (*layer as f32) * step_x + node_w * 0.5;
        let lane_h = (rect.height() - pad_y * 2.0) / (snaps.len() as f32).max(1.0);
        for (lane_idx, snap) in snaps.iter().enumerate() {
            let y = rect.top() + pad_y + (lane_idx as f32 + 0.5) * lane_h;
            centers.insert(snap.clone(), Pos2::new(x, y));
        }
    }

    for (snap, parent_opt) in parents {
        if let Some(parent) = parent_opt
            && let (Some(&p_pos), Some(&c_pos)) = (centers.get(parent), centers.get(snap))
        {
            let is_bad = mismatched_snaps.contains(snap);
            let edge_color = if is_bad {
                theme::STATUS_FAIL
            } else {
                theme::STATUS_INFO
            };
            let start = Pos2::new(p_pos.x + node_w * 0.5, p_pos.y);
            let end = Pos2::new(c_pos.x - node_w * 0.5, c_pos.y);
            painter.line_segment(
                [start, end],
                Stroke::new(if is_bad { 2.2_f32 } else { 1.5_f32 }, edge_color),
            );
        }
    }

    for (snap, &center) in &centers {
        let is_bad = mismatched_snaps.contains(snap);
        let is_head = head_snapshot == Some(snap.as_str());
        let border = if is_bad {
            theme::STATUS_FAIL
        } else if is_head {
            head_accent
        } else {
            theme::STATUS_INFO
        };
        let fill = if is_bad {
            Color32::from_rgba_unmultiplied(239, 68, 68, 36)
        } else if is_head {
            visuals.selection.bg_fill
        } else {
            node_fill
        };
        let nrect = Rect::from_center_size(center, Vec2::new(node_w, node_h));
        painter.rect(
            nrect,
            CornerRadius::same(5),
            fill,
            Stroke::new(1.4_f32, border),
            egui::StrokeKind::Inside,
        );
        let label = if is_head {
            format!("{snap} *")
        } else {
            snap.clone()
        };
        painter.text(
            center,
            Align2::CENTER_CENTER,
            label,
            FontId::monospace(10.5),
            text_primary,
        );
    }
}
