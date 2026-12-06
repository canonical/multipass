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

use crate::engine::diagnostics::{
    CommandOutcomeView, CommandTimingTable, ObservedStateView, StepDiagnostic, StepVerdict,
    TimingDisplay, TraceDocument, generate_restore_stale_head_fixture,
};
use crate::engine::worker::{
    FaultSelection, LiveProgress, ShrinkJobResult, StudioWorker, WorkerCommand, WorkerTerminalEvent,
};
use crate::ui::{diagrams, theme};
use egui::{Color32, RichText, Stroke};
use multipass_pbt::adapter::SimulatorFault;
use multipass_pbt::model::MismatchKind;
use multipass_pbt::runner::CleanupPolicy;
use multipass_pbt::shrink::{DEFAULT_SIM_MAX_REPLAYS, ShrinkConfig, ShrinkSummary};
use multipass_pbt::trace::TraceStatus;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailTab {
    StepDiagnosis,
    CommandStats,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveArtifactView {
    Original,
    Replay,
    Minimized,
}

pub struct ResultsView {
    /// Original loaded trace (never mutated by simulator replays or shrinking).
    pub original_doc: Option<TraceDocument>,
    /// Most recent simulator replay result, if any.
    pub replay_doc: Option<TraceDocument>,
    /// Minimized counterexample from the 5-pass shrinker, if any.
    pub minimized_doc: Option<TraceDocument>,
    pub shrink_summary: Option<ShrinkSummary>,
    pub active_view: ActiveArtifactView,
    pub selected_step: Option<usize>,
    pub path_input: String,
    pub fault_selection: FaultSelection,
    pub shrink_max_replays: usize,
    pub status_banner: Option<(String, Color32)>,
    pub load_error: Option<String>,
    detail_tab: DetailTab,
}

impl Default for ResultsView {
    fn default() -> Self {
        Self {
            original_doc: None,
            replay_doc: None,
            minimized_doc: None,
            shrink_summary: None,
            active_view: ActiveArtifactView::Original,
            selected_step: None,
            path_input: String::new(),
            fault_selection: FaultSelection::Recorded,
            shrink_max_replays: DEFAULT_SIM_MAX_REPLAYS,
            status_banner: None,
            load_error: None,
            detail_tab: DetailTab::StepDiagnosis,
        }
    }
}

impl ResultsView {
    pub fn active_document(&self) -> Option<&TraceDocument> {
        match self.active_view {
            ActiveArtifactView::Original => self.original_doc.as_ref(),
            ActiveArtifactView::Replay => self.replay_doc.as_ref().or(self.original_doc.as_ref()),
            ActiveArtifactView::Minimized => {
                self.minimized_doc.as_ref().or(self.original_doc.as_ref())
            }
        }
    }

    pub fn load_document(&mut self, doc: TraceDocument) {
        self.selected_step = doc.default_selected_step();
        if let Some(p) = &doc.source_path {
            self.path_input = p.clone();
        }
        self.load_error = None;
        self.status_banner = None;
        self.replay_doc = None;
        self.minimized_doc = None;
        self.shrink_summary = None;
        self.active_view = ActiveArtifactView::Original;
        self.fault_selection = FaultSelection::Recorded;
        self.original_doc = Some(doc);
    }

    pub fn load_path(&mut self, path: &std::path::Path) {
        match TraceDocument::load_from_path(path) {
            Ok(doc) => self.load_document(doc),
            Err(err) => {
                self.load_error = Some(format!("Failed to open `{}`: {err}", path.display()));
            }
        }
    }

    pub fn load_sample_restore_stale_head(&mut self) {
        let trace = generate_restore_stale_head_fixture();
        let doc = TraceDocument::from_trace(Arc::new(trace), "Sample: restore-stale-head", None);
        self.load_document(doc);
    }

    pub fn handle_terminal_event(&mut self, event: WorkerTerminalEvent) {
        match event {
            WorkerTerminalEvent::ReplayFinished {
                resolved_fault,
                trace,
                expected_signature_matched,
                ..
            } => {
                let fault_label = resolved_fault.map(|f| f.cli_name()).unwrap_or("none");
                let label = format!("Simulator Replay (fault: {fault_label})");
                let doc = TraceDocument::from_trace(trace, label, None);
                self.selected_step = doc.default_selected_step();
                let banner = match (doc.status(), expected_signature_matched) {
                    (TraceStatus::Cancelled, _) => (
                        "Replay stopped by user (original trace preserved).".to_string(),
                        theme::STATUS_WARN,
                    ),
                    (_, Some(true)) => (
                        format!("Replay reproduced exact FailureSignature (fault: {fault_label})."),
                        theme::STATUS_PASS,
                    ),
                    (TraceStatus::Passed, Some(false)) => (
                        format!(
                            "Replay passed with fault `{fault_label}` (original failing trace preserved)."
                        ),
                        theme::STATUS_INFO,
                    ),
                    (_, Some(false)) => (
                        format!(
                            "Replay finished with status {} (did not match original signature).",
                            doc.status()
                        ),
                        theme::STATUS_WARN,
                    ),
                    (_, None) => (
                        format!("Replay finished with status {}.", doc.status()),
                        theme::STATUS_INFO,
                    ),
                };
                self.replay_doc = Some(doc);
                self.active_view = ActiveArtifactView::Replay;
                self.status_banner = Some(banner);
            }
            WorkerTerminalEvent::ShrinkFinished {
                resolved_fault,
                result,
                ..
            } => {
                let fault_label = resolved_fault.map(|f| f.cli_name()).unwrap_or("none");
                match *result {
                    ShrinkJobResult::Minimized { trace, summary } => {
                        let label = format!(
                            "Minimized ({} -> {} steps, fault: {fault_label})",
                            summary.original_action_count,
                            trace.actions.len()
                        );
                        let doc = TraceDocument::from_trace(trace, label, None);
                        self.selected_step = doc.default_selected_step();
                        let banner = if summary.cancelled {
                            (
                                format!(
                                    "Shrink stopped early — retained verified {}-step incumbent ({} replays).",
                                    doc.trace.actions.len(),
                                    summary.replays_used
                                ),
                                theme::STATUS_WARN,
                            )
                        } else {
                            (
                                format!(
                                    "Shrunk {} -> {} steps in {} replay(s) (original trace preserved).",
                                    summary.original_action_count,
                                    doc.trace.actions.len(),
                                    summary.replays_used
                                ),
                                theme::STATUS_PASS,
                            )
                        };
                        self.minimized_doc = Some(doc);
                        self.shrink_summary = Some(summary);
                        self.active_view = ActiveArtifactView::Minimized;
                        self.status_banner = Some(banner);
                    }
                    ShrinkJobResult::BaselineNotReproducible { summary, .. } => {
                        self.shrink_summary = Some(summary);
                        self.status_banner = Some((
                            format!(
                                "Baseline did not reproduce original failure under fault `{fault_label}`."
                            ),
                            theme::STATUS_WARN,
                        ));
                    }
                    ShrinkJobResult::AbortedWithoutIncumbent { error, summary, .. } => {
                        self.shrink_summary = Some(summary);
                        self.status_banner = Some((
                            format!(
                                "Shrink aborted in {} without incumbent: {}",
                                error.phase, error.error
                            ),
                            theme::STATUS_FAIL,
                        ));
                    }
                    ShrinkJobResult::CancelledBeforeBaseline { summary } => {
                        self.shrink_summary = Some(summary);
                        self.status_banner = Some((
                            "Shrink stopped before baseline completed.".to_string(),
                            theme::STATUS_WARN,
                        ));
                    }
                }
            }
            WorkerTerminalEvent::JobError { message, .. } => {
                self.status_banner = Some((format!("Job error: {message}"), theme::STATUS_FAIL));
            }
            WorkerTerminalEvent::PlanRunFinished { .. }
            | WorkerTerminalEvent::PlanSessionCompleted { .. } => {}
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, worker: &StudioWorker) {
        let busy = worker.is_busy();
        let live_progress = worker.latest_progress();

        // Top Open / Load toolbar.
        theme::card_frame(ui).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Open Trace...").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("Trace JSON", &["json"])
                        .pick_file()
                {
                    self.load_path(&path);
                }

                ui.separator();
                ui.label(RichText::new("Path:").weak());
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.path_input)
                        .desired_width(280.0)
                        .hint_text("/path/to/trace.json"),
                );
                if (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    || ui.button("Load").clicked()
                {
                    let p = PathBuf::from(self.path_input.trim());
                    if !p.as_os_str().is_empty() {
                        self.load_path(&p);
                    }
                }

                ui.separator();
                if ui.button("Load Sample: restore-stale-head").clicked() {
                    self.load_sample_restore_stale_head();
                }
            });
        });

        if let Some(err) = &self.load_error {
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(239, 68, 68, 28))
                .stroke(Stroke::new(1.0_f32, theme::STATUS_FAIL))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.label(RichText::new(err).color(theme::STATUS_FAIL));
                });
        }

        let Some(orig_doc) = self.original_doc.clone() else {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.heading("No Trace Loaded");
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "Open a saved multipass-pbt TraceArtifact JSON file, or load the built-in restore-stale-head sample.",
                    )
                    .weak(),
                );
                ui.add_space(12.0);
                if ui.button("Load Sample: restore-stale-head").clicked() {
                    self.load_sample_restore_stale_head();
                }
            });
            return;
        };

        // Simulator Replay / Shrink / Save action bar.
        ui.add_space(6.0);
        theme::card_frame(ui).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Simulator Fault:").weak());
                let current_fault_label = self.fault_selection.describe(&orig_doc.trace);
                egui::ComboBox::from_id_salt("sim_fault_combo")
                    .selected_text(current_fault_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.fault_selection,
                            FaultSelection::Recorded,
                            FaultSelection::Recorded.describe(&orig_doc.trace),
                        );
                        ui.selectable_value(
                            &mut self.fault_selection,
                            FaultSelection::NoFault,
                            "No fault (clean simulator)",
                        );
                        for fault in SimulatorFault::ALL {
                            ui.selectable_value(
                                &mut self.fault_selection,
                                FaultSelection::Specific(fault),
                                fault.cli_name(),
                            );
                        }
                    });

                ui.separator();
                if ui
                    .add_enabled(!busy, egui::Button::new("Replay in Simulator"))
                    .clicked()
                    && let Err(err) = worker.submit(WorkerCommand::ReplayInSimulator {
                        trace: Arc::clone(&orig_doc.trace),
                        fault_selection: self.fault_selection,
                        cleanup_policy: CleanupPolicy::Always,
                        pacing_delay_ms: 0,
                    })
                {
                    self.status_banner =
                        Some((format!("Cannot start replay: {err}"), theme::STATUS_WARN));
                }

                match orig_doc.shrink_eligibility() {
                    Ok(()) => {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Shrink Failure"))
                            .clicked()
                            && let Err(err) = worker.submit(WorkerCommand::ShrinkInSimulator {
                                trace: Arc::clone(&orig_doc.trace),
                                fault_selection: self.fault_selection,
                                shrink_config: ShrinkConfig {
                                    max_replays: self.shrink_max_replays,
                                    allow_infrastructure_failures: false,
                                    cleanup_policy: CleanupPolicy::Always,
                                },
                            })
                        {
                            self.status_banner =
                                Some((format!("Cannot start shrink: {err}"), theme::STATUS_WARN));
                        }
                    }
                    Err(reason) => {
                        ui.add_enabled(false, egui::Button::new("Shrink Failure"))
                            .on_disabled_hover_text(reason);
                    }
                }

                ui.separator();
                if let Some(min_doc) = &self.minimized_doc
                    && ui.button("Save Minimized Trace...").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .set_file_name("minimized.json")
                        .add_filter("Trace JSON", &["json"])
                        .save_file()
                {
                    match min_doc.trace.save(&path) {
                        Ok(()) => {
                            self.status_banner = Some((
                                format!("Saved minimized trace to `{}`.", path.display()),
                                theme::STATUS_PASS,
                            ));
                        }
                        Err(err) => {
                            self.status_banner = Some((
                                format!("Failed to save `{}`: {err}", path.display()),
                                theme::STATUS_FAIL,
                            ));
                        }
                    }
                }
            });

            // Artifact switcher when replay or minimized artifact exists.
            if self.replay_doc.is_some() || self.minimized_doc.is_some() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Viewing:").weak());
                    if ui
                        .selectable_label(
                            self.active_view == ActiveArtifactView::Original,
                            format!("Original ({} steps)", orig_doc.trace.actions.len()),
                        )
                        .clicked()
                    {
                        self.active_view = ActiveArtifactView::Original;
                        self.selected_step = orig_doc.default_selected_step();
                    }
                    if let Some(rep) = &self.replay_doc
                        && ui
                            .selectable_label(
                                self.active_view == ActiveArtifactView::Replay,
                                format!("Replay ({})", rep.status()),
                            )
                            .clicked()
                    {
                        self.active_view = ActiveArtifactView::Replay;
                        self.selected_step = rep.default_selected_step();
                    }
                    if let Some(min) = &self.minimized_doc
                        && ui
                            .selectable_label(
                                self.active_view == ActiveArtifactView::Minimized,
                                format!("Minimized ({} steps)", min.trace.actions.len()),
                            )
                            .clicked()
                    {
                        self.active_view = ActiveArtifactView::Minimized;
                        self.selected_step = min.default_selected_step();
                    }
                });
            }
        });

        // Live worker progress bar (with Pause / Resume / Stop).
        if let Some(prog) = live_progress {
            ui.add_space(6.0);
            render_live_progress_banner(ui, &prog, worker);
        }

        // Terminal status banner.
        if let Some((msg, color)) = &self.status_banner {
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(
                    color.r(),
                    color.g(),
                    color.b(),
                    22,
                ))
                .stroke(Stroke::new(1.0_f32, *color))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.label(RichText::new(msg).color(*color));
                });
        }

        // Collapsible 5-pass shrinker summary when available.
        if let Some(summary) = &self.shrink_summary {
            ui.add_space(6.0);
            egui::CollapsingHeader::new(format!(
                "Shrinker Summary: {} -> {} steps ({} / {} replays{})",
                summary.original_action_count,
                summary
                    .final_action_count
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "—".to_string()),
                summary.replays_used,
                summary.max_replays,
                if summary.cancelled { ", cancelled" } else { "" }
            ))
            .default_open(false)
            .show(ui, |ui| {
                for p in &summary.passes {
                    ui.label(
                        RichText::new(format!(
                            "  {}: considered={}, rejected_offline={}, dup={}, replays={}, reduced={}, steps_after={}",
                            p.pass_name,
                            p.candidates_considered,
                            p.candidates_rejected_offline,
                            p.candidates_skipped_duplicate,
                            p.replays_executed,
                            p.reductions_accepted,
                            p.steps_after_pass
                        ))
                        .monospace()
                        .size(11.5),
                    );
                }
            });
        }

        let Some(doc) = self.active_document().cloned() else {
            return;
        };

        ui.add_space(8.0);
        render_summary_strip(ui, &doc);
        if let Some(setup_err) = doc.setup_error() {
            ui.add_space(8.0);
            render_setup_error_banner(ui, &doc, setup_err);
        }
        ui.add_space(8.0);

        ui.columns(2, |cols| {
            cols[0].vertical(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Execution Timeline ({} / {} executed)",
                        doc.trace.steps.len(),
                        doc.trace.actions.len()
                    ))
                    .strong()
                    .size(14.0),
                );
                ui.add_space(6.0);

                egui::ScrollArea::vertical()
                    .id_salt("timeline_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for step in &doc.steps {
                            let is_selected = self.selected_step == Some(step.index);
                            if render_timeline_row(ui, step, is_selected) {
                                self.selected_step = Some(step.index);
                            }
                            ui.add_space(4.0);
                        }
                    });
            });

            cols[1].vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(
                        &mut self.detail_tab,
                        DetailTab::StepDiagnosis,
                        "Step Diagnosis & Diff",
                    );
                    ui.selectable_value(
                        &mut self.detail_tab,
                        DetailTab::CommandStats,
                        "Command Timing & Stats",
                    );
                });
                ui.separator();

                egui::ScrollArea::vertical()
                    .id_salt("detail_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.detail_tab {
                        DetailTab::StepDiagnosis => {
                            if let Some(idx) = self.selected_step
                                && let Some(step) = doc.steps.get(idx)
                            {
                                render_step_detail(ui, &doc, step);
                            } else {
                                ui.label(
                                    RichText::new("Select a step on the left to inspect.").weak(),
                                );
                            }
                        }
                        DetailTab::CommandStats => {
                            render_timing_table(ui, &doc.timing_table);
                        }
                    });
            });
        });
    }
}

fn render_live_progress_banner(ui: &mut egui::Ui, prog: &LiveProgress, worker: &StudioWorker) {
    theme::card_frame(ui).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spinner();
            ui.label(RichText::new(&prog.phase_label).strong());
            ui.label(RichText::new(&prog.detail).weak());
            if let Some(best) = prog.best_shrink_len {
                theme::badge(ui, &format!("Best: {best} steps"), theme::STATUS_INFO);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if prog.stop_requested {
                    let msg = if prog.kind.is_shrink() {
                        "Stopping after current shrink replay..."
                    } else {
                        "Stopping after current command..."
                    };
                    theme::badge(ui, msg, theme::STATUS_WARN);
                } else {
                    if ui.button("Stop").clicked() {
                        worker.request_stop();
                    }
                    if prog.paused {
                        if ui.button("Resume").clicked() {
                            worker.request_resume();
                        }
                        theme::badge(ui, "Paused", theme::STATUS_WARN);
                    } else if ui.button("Pause").clicked() {
                        worker.request_pause();
                    }
                }
            });
        });
        if prog.total_units > 0 {
            ui.add_space(4.0);
            let frac = (prog.completed_units as f32 / prog.total_units as f32).clamp(0.0, 1.0);
            ui.add(egui::ProgressBar::new(frac).show_percentage());
        }
    });
}

fn render_summary_strip(ui: &mut egui::Ui, doc: &TraceDocument) {
    theme::card_frame(ui).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&doc.label).strong().size(14.0));
            let (status_label, status_color) = match doc.status() {
                TraceStatus::Passed => ("PASSED", theme::STATUS_PASS),
                TraceStatus::Failed => ("FAILED", theme::STATUS_FAIL),
                TraceStatus::InfrastructureError => ("INFRA ERROR", theme::STATUS_WARN),
                TraceStatus::Planned => ("PLANNED ONLY", theme::STATUS_MUTED),
                TraceStatus::Cancelled => ("CANCELLED", theme::STATUS_WARN),
            };
            theme::badge(ui, status_label, status_color);

            if let Some(fail_idx) = doc.trace.failing_step {
                theme::badge(
                    ui,
                    &format!("Failed at Step #{fail_idx}"),
                    theme::STATUS_FAIL,
                );
            }
            if let Some(env) = &doc.trace.environment
                && let Some(fault) = env.simulator_fault
            {
                theme::badge(
                    ui,
                    &format!("Fault: {}", fault.cli_name()),
                    theme::STATUS_WARN,
                );
            }

            ui.separator();
            ui.label(
                RichText::new(format!(
                    "Executed: {}/{} cmds",
                    doc.timing_table.total_executed_commands,
                    doc.trace.actions.len()
                ))
                .weak(),
            );
            ui.separator();
            ui.label(
                RichText::new(format!(
                    "Trace total: {}",
                    TimingDisplay::Recorded(doc.trace.total_duration_ms)
                ))
                .weak(),
            );
        });
    });
}

fn render_setup_error_banner(
    ui: &mut egui::Ui,
    doc: &TraceDocument,
    setup_err: &multipass_pbt::trace::PhaseAdapterError,
) {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(217, 119, 6, 24))
        .stroke(Stroke::new(1.2_f32, theme::STATUS_WARN))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("Setup Failure in Phase: {}", setup_err.phase))
                        .strong()
                        .color(theme::STATUS_WARN)
                        .size(14.0),
                );
                if let Some(sig) = doc.failure_signature() {
                    theme::badge(ui, &format!("{:?}", sig.kind), theme::STATUS_WARN);
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("Error: {}", setup_err.error))
                    .monospace()
                    .size(12.0),
            );
            if let Err(reason) = doc.shrink_eligibility() {
                ui.add_space(4.0);
                ui.label(RichText::new(reason).italics().weak().size(11.5));
            }
        });
}

fn render_timeline_row(ui: &mut egui::Ui, step: &StepDiagnostic, selected: bool) -> bool {
    let verdict_color = verdict_color(step.verdict);
    let border_override = (step.verdict == StepVerdict::Failed).then_some(theme::STATUS_FAIL);
    let frame = theme::selectable_card_frame(ui, selected, border_override);

    let resp = frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let secondary = theme::secondary_text_color(ui);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("#{}", step.index))
                        .monospace()
                        .strong()
                        .color(secondary),
                );
                theme::badge(ui, step.verdict.label(), verdict_color);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("cmd: {}", step.command_time))
                            .monospace()
                            .size(11.0)
                            .color(secondary),
                    );
                });
            });
            ui.add_space(3.0);
            let cmd_text = RichText::new(&step.cli_command).monospace().size(12.0);
            ui.add(
                egui::Label::new(if step.verdict == StepVerdict::NotExecuted {
                    cmd_text.color(secondary)
                } else {
                    cmd_text
                })
                .wrap(),
            );
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Outcome: {}", step.command_outcome.short_label()))
                        .size(11.0)
                        .color(outcome_color(&step.command_outcome)),
                )
                .wrap(),
            );
        })
        .response
        .interact(egui::Sense::click());

    resp.clicked()
}

fn render_step_detail(ui: &mut egui::Ui, doc: &TraceDocument, step: &StepDiagnostic) {
    theme::card_frame(ui).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("Step #{}", step.index))
                    .strong()
                    .size(15.0),
            );
            theme::badge(
                ui,
                &format!("Verdict: {}", step.verdict.label()),
                verdict_color(step.verdict),
            );
            theme::badge(
                ui,
                &format!("Command: {}", step.command_outcome.short_label()),
                outcome_color(&step.command_outcome),
            );
        });
        ui.add_space(4.0);
        ui.label(RichText::new(&step.cli_command).monospace().size(13.0));
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("Command time: {}", step.command_time))
                    .weak()
                    .size(12.0),
            );
            ui.separator();
            ui.label(
                RichText::new(format!("Total step time: {}", step.total_step_time))
                    .weak()
                    .size(12.0),
            );
            ui.separator();
            ui.label(
                RichText::new(format!("Expected outcome: {}", step.expected_outcome))
                    .weak()
                    .size(12.0),
            );
        });
    });

    ui.add_space(8.0);

    if !step.explanations.is_empty() || step.adapter_error.is_some() {
        egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(239, 68, 68, 22))
            .stroke(Stroke::new(1.2_f32, theme::STATUS_FAIL))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Failure Diagnosis")
                            .strong()
                            .color(theme::STATUS_FAIL)
                            .size(14.0),
                    );
                    if let Some(sig) = doc.failure_signature()
                        && doc.trace.failing_step == Some(step.index)
                    {
                        theme::badge(ui, &format!("{:?}", sig.kind), theme::STATUS_FAIL);
                    }
                });

                if let Some(err) = &step.adapter_error {
                    ui.add_space(4.0);
                    ui.label(format!(
                        "Infrastructure error in {}: {}",
                        err.phase, err.error
                    ));
                }

                for exp in &step.explanations {
                    ui.add_space(6.0);
                    ui.label(RichText::new(&exp.headline).strong().size(13.0));
                    if let Some(inferred) = &exp.inferred_cause {
                        ui.label(
                            RichText::new(inferred)
                                .italics()
                                .size(11.5)
                                .color(theme::STATUS_WARN),
                        );
                    }
                    ui.label(
                        RichText::new(format!(
                            "Sources: {}  |  expected: {}  |  observed: {}",
                            exp.sources.join(", "),
                            exp.expected_raw,
                            exp.observed_raw
                        ))
                        .monospace()
                        .size(11.0)
                        .weak(),
                    );
                }
            });
        ui.add_space(8.0);
    }

    theme::card_frame(ui).show(ui, |ui| {
        ui.label(
            RichText::new("Expected vs. Observed State")
                .strong()
                .size(13.5),
        );
        ui.add_space(6.0);

        let expected_map = diagrams::expected_state_map(&step.expected_state);
        diagrams::lifecycle_diagram(ui, "Expected Lifecycle State (Model)", &expected_map);
        ui.add_space(8.0);

        match &step.observed {
            ObservedStateView::Present(raw) => {
                let observed_map = diagrams::observed_state_map(raw);
                diagrams::lifecycle_diagram(
                    ui,
                    "Observed Lifecycle State (Adapter)",
                    &observed_map,
                );
            }
            ObservedStateView::NoObservation { reason } => {
                theme::card_frame(ui).show(ui, |ui| {
                    ui.label(
                        RichText::new("No observation recorded")
                            .strong()
                            .color(theme::STATUS_WARN),
                    );
                    ui.label(RichText::new(reason).weak().size(12.0));
                });
            }
        }

        let mut all_vms: BTreeSet<String> = step.expected_state.vms.keys().cloned().collect();
        if let ObservedStateView::Present(raw) = &step.observed {
            all_vms.extend(raw.snapshots_detailed.keys().cloned());
            all_vms.extend(raw.snapshots_short.keys().cloned());
        }

        let mismatched_snaps: BTreeSet<String> = step
            .mismatches
            .iter()
            .filter(|m| {
                matches!(
                    m.kind,
                    MismatchKind::SnapshotMetadata | MismatchKind::SnapshotChildrenTree
                )
            })
            .filter_map(|m| {
                let open = m.subject.find('[')?;
                let close = m.subject.find("].")?;
                let inside = &m.subject[open + 1..close];
                inside.split_once('.').map(|(_, snap)| snap.to_string())
            })
            .collect();

        for vm_name in all_vms {
            let exp_parents: BTreeMap<String, Option<String>> = step
                .expected_state
                .vms
                .get(&vm_name)
                .map(|vm| {
                    vm.snapshots
                        .iter()
                        .map(|(k, s)| (k.clone(), s.parent.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let exp_head = step
                .expected_state
                .vms
                .get(&vm_name)
                .and_then(|vm| vm.head_snapshot.as_deref());

            let obs_parents: Option<BTreeMap<String, Option<String>>> = match &step.observed {
                ObservedStateView::Present(raw) => {
                    let mut map = BTreeMap::new();
                    if let Some(det) = raw.snapshots_detailed.get(&vm_name) {
                        for (snap, info) in det {
                            let parent = if info.parent.is_empty() {
                                None
                            } else {
                                Some(info.parent.clone())
                            };
                            map.insert(snap.clone(), parent);
                        }
                    } else if let Some(short) = raw.snapshots_short.get(&vm_name) {
                        for (snap, (parent, _)) in short {
                            let p = if parent.is_empty() {
                                None
                            } else {
                                Some(parent.clone())
                            };
                            map.insert(snap.clone(), p);
                        }
                    }
                    Some(map)
                }
                ObservedStateView::NoObservation { .. } => None,
            };

            if exp_parents.is_empty() && obs_parents.as_ref().is_none_or(BTreeMap::is_empty) {
                continue;
            }

            ui.add_space(8.0);
            diagrams::snapshot_tree_diagram(
                ui,
                &format!("Expected Snapshot Ancestry ({vm_name}; * = model head)"),
                &exp_parents,
                exp_head,
                &mismatched_snaps,
            );
            if let Some(obs) = obs_parents {
                ui.add_space(4.0);
                diagrams::snapshot_tree_diagram(
                    ui,
                    &format!("Observed Snapshot Ancestry ({vm_name}; parent edges from Multipass)"),
                    &obs,
                    None,
                    &mismatched_snaps,
                );
            }
        }
    });

    ui.add_space(8.0);

    theme::card_frame(ui).show(ui, |ui| {
        ui.label(RichText::new("Command Receipt").strong().size(13.5));
        ui.add_space(4.0);
        if let Some(receipt) = &step.receipt {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("Exit code: {:?}", receipt.exit_code))
                        .monospace()
                        .size(12.0),
                );
                ui.separator();
                ui.label(
                    RichText::new(format!(
                        "Command duration: {}",
                        TimingDisplay::Recorded(receipt.duration_ms)
                    ))
                    .monospace()
                    .size(12.0),
                );
            });
            if !receipt.stdout.trim().is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("stdout:").weak().size(11.5));
                ui.label(RichText::new(receipt.stdout.trim()).monospace().size(11.5));
            }
            if !receipt.stderr.trim().is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("stderr:")
                        .color(theme::STATUS_WARN)
                        .size(11.5),
                );
                ui.label(
                    RichText::new(receipt.stderr.trim())
                        .monospace()
                        .size(11.5)
                        .color(theme::STATUS_WARN),
                );
            }
        } else {
            ui.label(
                RichText::new(
                    "No command receipt (step was not executed or failed before receipt).",
                )
                .weak(),
            );
        }

        if !step.stabilization_polls.is_empty() {
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "Stabilization polls ({}):",
                    step.stabilization_polls.len()
                ))
                .weak()
                .size(11.5),
            );
            for poll in &step.stabilization_polls {
                ui.label(
                    RichText::new(format!(
                        "  [{}] attempt #{} ({} ms, exit {:?}): {}",
                        poll.target,
                        poll.attempt,
                        poll.elapsed_ms,
                        poll.exit_code,
                        poll.output_or_error
                    ))
                    .monospace()
                    .size(11.0),
                );
            }
        }
    });
}

fn render_timing_table(ui: &mut egui::Ui, table: &CommandTimingTable) {
    theme::card_frame(ui).show(ui, |ui| {
        ui.label(
            RichText::new("Command Execution & Latency Stats")
                .strong()
                .size(14.0),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "Executed: {}  |  Passed: {} (Expected rejections: {})  |  Failed: {}  |  Infra: {}",
                table.total_executed_commands,
                table.total_passed_steps,
                table.total_expected_rejections,
                table.total_failed_steps,
                table.total_infra_errors,
            ))
            .weak()
            .size(12.0),
        );
        ui.add_space(8.0);

        egui::Grid::new("command_timing_grid")
            .striped(true)
            .spacing([14.0, 6.0])
            .show(ui, |ui| {
                for header in [
                    "Command",
                    "Runs",
                    "Pass",
                    "Exp Rej",
                    "Fail",
                    "Cmd Avg",
                    "Cmd Max",
                    "Total Step Avg",
                ] {
                    ui.label(RichText::new(header).strong().weak());
                }
                ui.end_row();

                for row in &table.rows {
                    ui.label(RichText::new(format!("{:?}", row.family)).monospace());
                    ui.label(row.executions.to_string());
                    ui.label(RichText::new(row.passed.to_string()).color(theme::STATUS_PASS));
                    ui.label(
                        RichText::new(row.expected_rejections.to_string())
                            .color(theme::STATUS_INFO),
                    );
                    if row.failed > 0 {
                        ui.label(RichText::new(row.failed.to_string()).color(theme::STATUS_FAIL));
                    } else {
                        ui.label(RichText::new("0").weak());
                    }
                    let cmd_avg = row
                        .command_timing
                        .as_ref()
                        .map(|d| TimingDisplay::Recorded(d.avg_ms))
                        .unwrap_or(TimingDisplay::NotRecorded);
                    let cmd_max = row
                        .command_timing
                        .as_ref()
                        .map(|d| TimingDisplay::Recorded(d.max_ms))
                        .unwrap_or(TimingDisplay::NotRecorded);
                    let total_avg = row
                        .total_step_timing
                        .as_ref()
                        .map(|d| TimingDisplay::Recorded(d.avg_ms))
                        .unwrap_or(TimingDisplay::NotRecorded);
                    ui.label(RichText::new(cmd_avg.format_human()).monospace());
                    ui.label(RichText::new(cmd_max.format_human()).monospace());
                    ui.label(RichText::new(total_avg.format_human()).monospace().weak());
                    ui.end_row();
                }
            });
    });
}

fn verdict_color(v: StepVerdict) -> Color32 {
    match v {
        StepVerdict::Passed => theme::STATUS_PASS,
        StepVerdict::Failed => theme::STATUS_FAIL,
        StepVerdict::InfraError => theme::STATUS_WARN,
        StepVerdict::NotExecuted => theme::STATUS_MUTED,
    }
}

fn outcome_color(o: &CommandOutcomeView) -> Color32 {
    match o {
        CommandOutcomeView::Succeeded => theme::STATUS_PASS,
        CommandOutcomeView::ExpectedRejection(_) => theme::STATUS_INFO,
        CommandOutcomeView::UnexpectedSuccess { .. }
        | CommandOutcomeView::UnexpectedRejection { .. }
        | CommandOutcomeView::UnclassifiedFailure { .. } => theme::STATUS_FAIL,
        CommandOutcomeView::InfraError(_) => theme::STATUS_WARN,
        CommandOutcomeView::NotExecuted => theme::STATUS_MUTED,
    }
}
