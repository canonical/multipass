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

use crate::engine::history::BoundedRunHistory;
use crate::engine::worker::{RepaintHook, StudioWorker, WorkerTerminalEvent};
use crate::ui::execute_view::{ExecuteAction, ExecuteView};
use crate::ui::live_confirm::{LiveConfirmDecision, PendingLiveOperation, show_live_confirm_modal};
use crate::ui::options_view::OptionsView;
use crate::ui::plan_view::PlanView;
use crate::ui::results_view::ResultsView;
use crate::ui::theme;
use egui::RichText;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudioStage {
    Plan,
    Execute,
    Results,
    Options,
}

pub struct StudioApp {
    pub stage: StudioStage,
    pub plan_view: PlanView,
    pub execute_view: ExecuteView,
    pub results: ResultsView,
    pub options_view: OptionsView,
    pub history: BoundedRunHistory,
    pub worker: StudioWorker,
    pub pending_live_confirm: Option<PendingLiveOperation>,
    pub close_prompt_open: bool,
    pub exiting_after_stop: bool,
}

impl StudioApp {
    pub fn new(initial_trace: Option<PathBuf>) -> Self {
        Self::with_repaint_hook(initial_trace, Arc::new(|| {}))
    }

    pub fn with_repaint_hook(initial_trace: Option<PathBuf>, repaint: RepaintHook) -> Self {
        let mut results = ResultsView::default();
        let stage = if let Some(path) = initial_trace {
            results.load_path(&path);
            StudioStage::Results
        } else {
            StudioStage::Plan
        };
        let worker = StudioWorker::spawn(repaint);
        Self {
            stage,
            plan_view: PlanView::default(),
            execute_view: ExecuteView::default(),
            results,
            options_view: OptionsView::default(),
            history: BoundedRunHistory::default(),
            worker,
            pending_live_confirm: None,
            close_prompt_open: false,
            exiting_after_stop: false,
        }
    }

    pub fn drain_worker_events(&mut self) {
        for ev in self.worker.drain_terminal_events() {
            match ev {
                WorkerTerminalEvent::PlanRunFinished {
                    test_name,
                    cycle,
                    trace,
                    ..
                } => {
                    let entry = self.history.record_run(test_name, cycle, trace);
                    if let Some(doc) = BoundedRunHistory::document_for_entry(&entry) {
                        self.results.load_document(doc);
                    }
                }
                WorkerTerminalEvent::PlanSessionCompleted {
                    runs_executed,
                    stopped_by_user,
                    stopped_by_failure,
                    ..
                } => {
                    let msg = if stopped_by_user {
                        format!("Execution stopped by user after {runs_executed} run(s).")
                    } else if stopped_by_failure {
                        format!("Execution stopped on failure after {runs_executed} run(s).")
                    } else {
                        format!("Execution completed ({runs_executed} run(s)).")
                    };
                    self.execute_view.status_message = Some(msg);
                }
                other => {
                    self.results.handle_terminal_event(other);
                }
            }
        }
    }

    pub fn render_ui(&mut self, ctx: &egui::Context) {
        self.drain_worker_events();

        // Intercept window close while a worker job is active.
        if ctx.input(|i| i.viewport().close_requested()) && self.worker.is_busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_prompt_open = true;
        }
        if self.exiting_after_stop && !self.worker.is_busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        egui::TopBottomPanel::top("studio_top_bar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Multipass PBT Studio").strong().size(15.0));
                ui.separator();
                if ui
                    .selectable_label(self.stage == StudioStage::Plan, "1. Plan")
                    .clicked()
                {
                    self.stage = StudioStage::Plan;
                }
                ui.label(">");
                if ui
                    .selectable_label(self.stage == StudioStage::Execute, "2. Execute")
                    .clicked()
                {
                    self.stage = StudioStage::Execute;
                }
                ui.label(">");
                if ui
                    .selectable_label(self.stage == StudioStage::Results, "3. Results")
                    .clicked()
                {
                    self.stage = StudioStage::Results;
                }
                ui.separator();
                if ui
                    .selectable_label(self.stage == StudioStage::Options, "Options")
                    .clicked()
                {
                    self.stage = StudioStage::Options;
                }
                if self.worker.is_busy() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        theme::badge(ui, "Job Running", theme::STATUS_INFO);
                    });
                }
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| match self.stage {
            StudioStage::Plan => {
                if self.plan_view.show(ui, &self.options_view.model_config) {
                    self.stage = StudioStage::Execute;
                }
            }
            StudioStage::Execute => {
                match self
                    .execute_view
                    .show(ui, &self.plan_view.plan, &self.worker, &self.history)
                {
                    ExecuteAction::None => {}
                    ExecuteAction::InspectEntry(entry) => {
                        if let Some(doc) = BoundedRunHistory::document_for_entry(&entry) {
                            self.results.load_document(doc);
                            self.stage = StudioStage::Results;
                        }
                    }
                    ExecuteAction::RequestLiveConfirm(pending) => {
                        self.pending_live_confirm = Some(pending);
                    }
                }
            }
            StudioStage::Results => {
                self.results.show(ui, &self.worker);
            }
            StudioStage::Options => {
                self.options_view
                    .show(ui, &mut self.plan_view.plan, self.plan_view.selected_test);
            }
        });

        // Mandatory Live-CLI confirmation modal.
        if let LiveConfirmDecision::Confirmed(cmd) =
            show_live_confirm_modal(ctx, &mut self.pending_live_confirm)
            && let Err(err) = self.worker.submit(*cmd)
        {
            self.execute_view.status_message = Some(format!("Cannot start live job: {err}"));
        }

        // Clean shutdown modal during active job.
        if self.close_prompt_open {
            egui::Window::new("Job Running — Confirm Exit")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(
                        "A job is currently running. Stop after the current command and exit?",
                    );
                    if self.exiting_after_stop {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Stopping after current command and running cleanup...");
                        });
                    } else {
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui.button("Keep Running").clicked() {
                                self.close_prompt_open = false;
                            }
                            if ui.button("Stop & Exit").clicked() {
                                self.worker.request_stop();
                                self.exiting_after_stop = true;
                            }
                        });
                    }
                });
        }
    }
}

impl eframe::App for StudioApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.render_ui(ctx);
    }
}
