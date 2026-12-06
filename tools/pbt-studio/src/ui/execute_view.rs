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

use crate::engine::history::{BoundedRunHistory, RunHistoryEntry};
use crate::engine::plan::TestPlan;
use crate::engine::worker::{
    ExecutablePlanItem, ExecutionMode, OnFailurePolicy, StudioWorker, WorkerCommand,
};
use crate::ui::live_confirm::{PendingLiveOperation, PendingLivePayload};
use crate::ui::{diagrams, theme};
use egui::RichText;
use multipass_pbt::adapter::{CliConfig, SimulatorFault};
use multipass_pbt::runner::CleanupPolicy;
use multipass_pbt::trace::TraceStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecutionTarget {
    #[default]
    Simulator,
    LiveCli,
}

pub struct ExecuteView {
    pub target: ExecutionTarget,
    pub sim_fault: Option<SimulatorFault>,
    pub pacing_delay_ms: u64,
    pub repeat_mode: bool,
    pub repeat_count: usize,
    pub on_failure: OnFailurePolicy,
    pub cleanup_policy: CleanupPolicy,
    pub multipass_bin: String,
    pub status_message: Option<String>,
}

impl Default for ExecuteView {
    fn default() -> Self {
        Self {
            target: ExecutionTarget::Simulator,
            sim_fault: None,
            pacing_delay_ms: 0,
            repeat_mode: false,
            repeat_count: 3,
            on_failure: OnFailurePolicy::StopSession,
            cleanup_policy: CleanupPolicy::Always,
            multipass_bin: "multipass".to_string(),
            status_message: None,
        }
    }
}

pub enum ExecuteAction {
    None,
    InspectEntry(RunHistoryEntry),
    RequestLiveConfirm(PendingLiveOperation),
}

impl ExecuteView {
    pub fn mode(&self) -> ExecutionMode {
        if self.repeat_mode {
            ExecutionMode::RepeatNTimes {
                count: self.repeat_count.max(1),
            }
        } else {
            ExecutionMode::RunOnce
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        plan: &TestPlan,
        worker: &StudioWorker,
        history: &BoundedRunHistory,
    ) -> ExecuteAction {
        let mut action = ExecuteAction::None;
        let busy = worker.is_busy();
        let live_prog = worker.latest_progress();

        // Strategy & target controls bar.
        theme::card_frame(ui).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Target:").weak());
                ui.selectable_value(&mut self.target, ExecutionTarget::Simulator, "Simulator");
                ui.selectable_value(&mut self.target, ExecutionTarget::LiveCli, "Live CLI");

                ui.separator();
                match self.target {
                    ExecutionTarget::Simulator => {
                        ui.label(RichText::new("Fault:").weak());
                        let fault_label = self.sim_fault.map(|f| f.cli_name()).unwrap_or("none");
                        egui::ComboBox::from_id_salt("exec_sim_fault")
                            .selected_text(fault_label)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.sim_fault, None, "none");
                                for f in SimulatorFault::ALL {
                                    ui.selectable_value(&mut self.sim_fault, Some(f), f.cli_name());
                                }
                            });
                        ui.separator();
                        ui.label(RichText::new("Pacing (ms):").weak());
                        ui.add(
                            egui::DragValue::new(&mut self.pacing_delay_ms)
                                .range(0..=500)
                                .speed(5),
                        )
                        .on_hover_text(
                            "Visual pacing between steps (excluded from command & step timers).",
                        );
                    }
                    ExecutionTarget::LiveCli => {
                        ui.label(RichText::new("Binary:").color(theme::secondary_text_color(ui)));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.multipass_bin)
                                .desired_width(220.0),
                        );
                        if ui.button("Browse...").clicked()
                            && let Some(path) = rfd::FileDialog::new()
                                .set_title("Select multipass executable")
                                .pick_file()
                        {
                            self.multipass_bin = path.display().to_string();
                        }
                        theme::badge(ui, "Per-run wipe confirmation required", theme::STATUS_WARN);
                    }
                }
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Strategy:").weak());
                ui.selectable_value(&mut self.repeat_mode, false, "Run Once");
                ui.selectable_value(&mut self.repeat_mode, true, "Repeat N Times");
                if self.repeat_mode {
                    ui.add(egui::DragValue::new(&mut self.repeat_count).range(1..=100));
                }

                ui.separator();
                ui.label(RichText::new("On Failure:").weak());
                ui.selectable_value(
                    &mut self.on_failure,
                    OnFailurePolicy::StopSession,
                    "Stop Session",
                );
                ui.selectable_value(
                    &mut self.on_failure,
                    OnFailurePolicy::ContinueNext,
                    "Continue Next",
                );

                ui.separator();
                ui.label(RichText::new("Cleanup:").weak());
                egui::ComboBox::from_id_salt("exec_cleanup")
                    .selected_text(format!("{:?}", self.cleanup_policy))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.cleanup_policy,
                            CleanupPolicy::Always,
                            "Always",
                        );
                        ui.selectable_value(
                            &mut self.cleanup_policy,
                            CleanupPolicy::OnSuccessOnly,
                            "OnSuccessOnly",
                        );
                        ui.selectable_value(
                            &mut self.cleanup_policy,
                            CleanupPolicy::Never,
                            "Never",
                        );
                    });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if busy {
                        if worker.is_stop_requested() {
                            theme::badge(
                                ui,
                                "Stopping after current command...",
                                theme::STATUS_WARN,
                            );
                        } else {
                            if ui.button("Stop").clicked() {
                                worker.request_stop();
                            }
                            if worker.is_paused() {
                                if ui.button("Resume").clicked() {
                                    worker.request_resume();
                                }
                                theme::badge(ui, "Paused", theme::STATUS_WARN);
                            } else if ui.button("Pause").clicked() {
                                worker.request_pause();
                            }
                        }
                    } else {
                        let valid_plan = !plan.tests.is_empty()
                            && plan.tests.iter().all(|t| t.evaluate().is_valid());
                        if ui
                            .add_enabled(valid_plan, egui::Button::new("Start Execution"))
                            .on_disabled_hover_text("Plan must have at least one valid test.")
                            .clicked()
                        {
                            let items: Vec<ExecutablePlanItem> = plan
                                .tests
                                .iter()
                                .map(|t| ExecutablePlanItem {
                                    name: t.name.clone(),
                                    config: t.config.clone(),
                                    actions: t.actions.clone(),
                                    generation: t.generation.clone(),
                                })
                                .collect();
                            let mode = self.mode();
                            match self.target {
                                ExecutionTarget::Simulator => {
                                    match worker.submit(WorkerCommand::RunPlanInSimulator {
                                        tests: items,
                                        mode,
                                        on_failure: self.on_failure,
                                        fault: self.sim_fault,
                                        cleanup_policy: self.cleanup_policy,
                                        pacing_delay_ms: self.pacing_delay_ms,
                                    }) {
                                        Ok(_) => {
                                            self.status_message = None;
                                        }
                                        Err(err) => {
                                            self.status_message = Some(format!("Busy: {err}"));
                                        }
                                    }
                                }
                                ExecutionTarget::LiveCli => {
                                    let total_runs = items.len() * mode.cycles();
                                    let cli_config = CliConfig {
                                        multipass_bin: self.multipass_bin.clone(),
                                        ..CliConfig::default()
                                    };
                                    action =
                                        ExecuteAction::RequestLiveConfirm(PendingLiveOperation {
                                            cli_config,
                                            operation_summary: format!(
                                                "Execute {} planned test(s) ({})",
                                                items.len(),
                                                mode.describe()
                                            ),
                                            budget_summary: format!(
                                                "{total_runs} total test run(s), cleanup={:?}",
                                                self.cleanup_policy
                                            ),
                                            payload: PendingLivePayload::RunPlan {
                                                tests: items,
                                                mode,
                                                on_failure: self.on_failure,
                                                cleanup_policy: self.cleanup_policy,
                                            },
                                        });
                                }
                            }
                        }
                    }
                });
            });
        });

        if let Some(msg) = &self.status_message {
            ui.add_space(4.0);
            ui.label(RichText::new(msg).color(theme::STATUS_WARN));
        }

        ui.add_space(8.0);

        // Live preview + bounded run history.
        ui.columns(2, |cols| {
            cols[0].vertical(|ui| {
                theme::card_frame(ui).show(ui, |ui| {
                    ui.label(RichText::new("Live Execution Preview").strong().size(14.0));
                    ui.add_space(6.0);
                    if let Some(prog) = &live_prog {
                        ui.horizontal_wrapped(|ui| {
                            ui.spinner();
                            if let Some(name) = &prog.current_test_name {
                                ui.label(RichText::new(name).strong());
                            }
                            if let (Some(c), Some(tc)) = (prog.current_cycle, prog.total_cycles) {
                                theme::badge(ui, &format!("Cycle {c}/{tc}"), theme::STATUS_INFO);
                            }
                        });
                        ui.label(RichText::new(&prog.phase_label).strong());
                        ui.label(RichText::new(&prog.detail).monospace().weak());
                        if prog.total_units > 0 {
                            let frac = (prog.completed_units as f32 / prog.total_units as f32)
                                .clamp(0.0, 1.0);
                            ui.add(egui::ProgressBar::new(frac).show_percentage());
                        }
                        if let Some(state) = &prog.live_predicted_state {
                            ui.add_space(8.0);
                            let map = diagrams::expected_state_map(state);
                            diagrams::lifecycle_diagram(ui, "Live Predicted State", &map);
                        }
                    } else {
                        ui.label(
                            RichText::new(
                                "Idle. Configure target and strategy above, then click Start Execution.",
                            )
                            .weak(),
                        );
                    }
                });

                ui.add_space(8.0);
                theme::card_frame(ui).show(ui, |ui| {
                    ui.label(RichText::new("Cumulative Session Counters").strong());
                    ui.label(format!(
                        "Runs: {}  |  Passed: {}  |  Failed: {}  |  Infra: {}  |  Cancelled: {}",
                        history.counters.total_runs,
                        history.counters.passed_runs,
                        history.counters.failed_runs,
                        history.counters.infra_error_runs,
                        history.counters.cancelled_runs,
                    ));
                    ui.label(
                        RichText::new(format!(
                            "Commands executed: {}  |  Retained memory: {} KiB / {} KiB  |  Evicted details: {}",
                            history.counters.total_commands_executed,
                            history.retained_bytes / 1024,
                            history.max_retained_bytes / 1024,
                            history.counters.evicted_detail_count,
                        ))
                        .weak()
                        .size(11.5),
                    );
                });
            });

            cols[1].vertical(|ui| {
                if let Some(oversized) = &history.active_oversized_failure {
                    theme::card_frame(ui).show(ui, |ui| {
                        ui.label(
                            RichText::new("Active Oversized Failure (held for inspection/saving)")
                                .strong()
                                .color(theme::STATUS_FAIL),
                        );
                        if ui.button("Inspect Oversized Failure in Results ->").clicked() {
                            action = ExecuteAction::InspectEntry(oversized.clone());
                        }
                    });
                    ui.add_space(6.0);
                }

                ui.label(
                    RichText::new(format!(
                        "Retained Failures ({} / {})",
                        history.retained_failures.len(),
                        history.max_retained_failures
                    ))
                    .strong(),
                );
                for entry in history.retained_failures.iter().rev() {
                    ui.horizontal(|ui| {
                        theme::badge(ui, &format!("Run #{}", entry.run_number), theme::STATUS_FAIL);
                        ui.label(&entry.test_name);
                        if entry.trace.is_some() && ui.small_button("Inspect ->").clicked() {
                            action = ExecuteAction::InspectEntry(entry.clone());
                        }
                    });
                }

                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "Recent Runs ({} / {})",
                        history.recent_runs.len(),
                        history.max_recent_runs
                    ))
                    .strong(),
                );
                egui::ScrollArea::vertical()
                    .id_salt("recent_runs_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for entry in history.recent_runs.iter().rev() {
                            ui.horizontal(|ui| {
                                let col = match entry.status {
                                    TraceStatus::Passed => theme::STATUS_PASS,
                                    TraceStatus::Failed => theme::STATUS_FAIL,
                                    TraceStatus::InfrastructureError | TraceStatus::Cancelled => {
                                        theme::STATUS_WARN
                                    }
                                    TraceStatus::Planned => theme::STATUS_MUTED,
                                };
                                theme::badge(
                                    ui,
                                    &format!("#{} {:?}", entry.run_number, entry.status),
                                    col,
                                );
                                ui.label(format!(
                                    "{} (c{}, {}/{} cmds)",
                                    entry.test_name,
                                    entry.cycle,
                                    entry.executed_steps,
                                    entry.total_actions
                                ));
                                if entry.trace.is_some() {
                                    if ui.small_button("Inspect ->").clicked() {
                                        action = ExecuteAction::InspectEntry(entry.clone());
                                    }
                                } else {
                                    ui.label(RichText::new("(detail evicted)").weak().size(11.0));
                                }
                            });
                        }
                    });
            });
        });

        action
    }
}
