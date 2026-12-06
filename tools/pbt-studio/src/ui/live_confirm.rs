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

use crate::engine::worker::{
    ExecutablePlanItem, ExecutionMode, LiveCliConfirmation, OnFailurePolicy, WorkerCommand,
};
use crate::ui::theme;
use egui::{Color32, RichText, Stroke};
use multipass_pbt::adapter::CliConfig;
use multipass_pbt::runner::CleanupPolicy;
use multipass_pbt::shrink::ShrinkConfig;
use multipass_pbt::trace::TraceArtifact;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum PendingLivePayload {
    RunPlan {
        tests: Vec<ExecutablePlanItem>,
        mode: ExecutionMode,
        on_failure: OnFailurePolicy,
        cleanup_policy: CleanupPolicy,
    },
    Replay {
        trace: Arc<TraceArtifact>,
        cleanup_policy: CleanupPolicy,
    },
    Shrink {
        trace: Arc<TraceArtifact>,
        shrink_config: ShrinkConfig,
    },
}

#[derive(Debug, Clone)]
pub struct PendingLiveOperation {
    pub cli_config: CliConfig,
    pub operation_summary: String,
    pub budget_summary: String,
    pub payload: PendingLivePayload,
}

impl PendingLiveOperation {
    pub fn into_confirmed_command(self) -> WorkerCommand {
        let confirmation = LiveCliConfirmation::confirm(
            self.cli_config.multipass_bin.clone(),
            self.operation_summary,
            self.budget_summary,
        );
        match self.payload {
            PendingLivePayload::RunPlan {
                tests,
                mode,
                on_failure,
                cleanup_policy,
            } => WorkerCommand::RunPlanInLiveCli {
                tests,
                mode,
                on_failure,
                cli_config: self.cli_config,
                cleanup_policy,
                confirmation,
            },
            PendingLivePayload::Replay {
                trace,
                cleanup_policy,
            } => WorkerCommand::ReplayInLiveCli {
                trace,
                cli_config: self.cli_config,
                cleanup_policy,
                confirmation,
            },
            PendingLivePayload::Shrink {
                trace,
                shrink_config,
            } => WorkerCommand::ShrinkInLiveCli {
                trace,
                cli_config: self.cli_config,
                shrink_config,
                confirmation,
            },
        }
    }
}

pub enum LiveConfirmDecision {
    Pending,
    Confirmed(Box<WorkerCommand>),
    Cancelled,
}

pub fn show_live_confirm_modal(
    ctx: &egui::Context,
    pending: &mut Option<PendingLiveOperation>,
) -> LiveConfirmDecision {
    let Some(op) = pending.clone() else {
        return LiveConfirmDecision::Pending;
    };

    let mut decision = LiveConfirmDecision::Pending;
    egui::Window::new("Confirm Live Multipass CLI Operation")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(239, 68, 68, 24))
                .stroke(Stroke::new(1.2_f32, theme::STATUS_FAIL))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(LiveCliConfirmation::DESTRUCTIVE_WARNING)
                            .strong()
                            .color(theme::STATUS_FAIL)
                            .size(14.0),
                    );
                });

            ui.add_space(8.0);
            egui::Grid::new("live_cli_confirm_grid")
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Multipass binary:").strong());
                    ui.label(RichText::new(&op.cli_config.multipass_bin).monospace());
                    ui.end_row();

                    ui.label(RichText::new("Operation:").strong());
                    ui.label(&op.operation_summary);
                    ui.end_row();

                    ui.label(RichText::new("Budget:").strong());
                    ui.label(&op.budget_summary);
                    ui.end_row();
                });

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    *pending = None;
                    decision = LiveConfirmDecision::Cancelled;
                }
                ui.add_space(8.0);
                if ui
                    .button(
                        RichText::new("Confirm & Delete All Instances to Run")
                            .strong()
                            .color(theme::STATUS_FAIL),
                    )
                    .clicked()
                    && let Some(taken) = pending.take()
                {
                    decision =
                        LiveConfirmDecision::Confirmed(Box::new(taken.into_confirmed_command()));
                }
            });
        });

    decision
}
