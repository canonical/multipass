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

use crate::engine::plan::{PlanStepStatus, TestPlan};
use crate::ui::{diagrams, theme};
use egui::{Color32, RichText, Stroke};
use multipass_pbt::generation::ExplorationStrategy;
use multipass_pbt::model::{
    CommandFamily, ModelConfig, MultipassAction, MultipassState, NameAllocator, ScenarioClass,
    TargetSelector, check_action_legality, instantiate, predict,
};
use multipass_pbt::trace::{ScenarioWeights, TraceArtifact};
use rand::SeedableRng;
use rand::rngs::StdRng;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuilderTab {
    ModelAssisted,
    GenerateSuite,
}

pub struct PlanView {
    pub plan: TestPlan,
    pub selected_test: Option<usize>,
    pub selected_plan_step: Option<usize>,
    pub selected_schema_idx: Option<usize>,
    pub draft_action: Option<MultipassAction>,
    pub gen_base_seed: u64,
    pub gen_count: usize,
    pub gen_steps: usize,
    pub gen_strategy: ExplorationStrategy,
    pub gen_error: Option<String>,
    builder_tab: BuilderTab,
    quick_rng: StdRng,
    name_alloc: NameAllocator,
}

impl Default for PlanView {
    fn default() -> Self {
        let mut plan = TestPlan::new();
        let idx = plan.add_manual_test("Test #1 (Manual)", ModelConfig::default());
        Self {
            plan,
            selected_test: Some(idx),
            selected_plan_step: None,
            selected_schema_idx: None,
            draft_action: None,
            gen_base_seed: 2026,
            gen_count: 2,
            gen_steps: 12,
            gen_strategy: ExplorationStrategy::CoverageGuided,
            gen_error: None,
            builder_tab: BuilderTab::ModelAssisted,
            quick_rng: StdRng::seed_from_u64(0x5042_5453_5455_4449),
            name_alloc: NameAllocator::new(),
        }
    }
}

impl PlanView {
    /// Returns `true` when the user clicks "Proceed to Execute ->".
    pub fn show(&mut self, ui: &mut egui::Ui, default_config: &ModelConfig) -> bool {
        let mut proceed_to_execute = false;
        let secondary = theme::secondary_text_color(ui);

        theme::card_frame(ui).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("+ Manual Test").clicked() {
                    let n = self.plan.tests.len() + 1;
                    let idx = self
                        .plan
                        .add_manual_test(format!("Test #{n} (Manual)"), default_config.clone());
                    self.selected_test = Some(idx);
                    self.draft_action = None;
                    self.selected_schema_idx = None;
                }
                if ui.button("Import Trace JSON...").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("Trace JSON", &["json"])
                        .pick_file()
                {
                    match TraceArtifact::load_validated(&path) {
                        Ok(trace) => {
                            let label = path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("Imported Trace")
                                .to_string();
                            let idx = self.plan.add_from_trace(label, &trace);
                            self.selected_test = Some(idx);
                            self.draft_action = None;
                            self.selected_schema_idx = None;
                            self.gen_error = None;
                        }
                        Err(err) => {
                            self.gen_error = Some(format!("Import failed: {err}"));
                        }
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can_execute = !self.plan.tests.is_empty()
                        && self.plan.tests.iter().all(|t| t.evaluate().is_valid());
                    if ui
                        .add_enabled(can_execute, egui::Button::new("Proceed to Execute ->"))
                        .on_disabled_hover_text(
                            "Add at least one valid test (fix any red illegal steps first).",
                        )
                        .clicked()
                    {
                        proceed_to_execute = true;
                    }
                });
            });
        });

        ui.add_space(8.0);

        ui.columns(3, |cols| {
            // Left column: Test Plan Queue.
            cols[0].vertical(|ui| {
                ui.label(
                    RichText::new(format!("Test Plan Queue ({})", self.plan.tests.len()))
                        .strong()
                        .size(14.0),
                );
                ui.add_space(6.0);
                let mut remove_idx = None;
                let mut dup_idx = None;
                egui::ScrollArea::vertical()
                    .id_salt("plan_queue_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (idx, test) in self.plan.tests.iter().enumerate() {
                            let eval = test.evaluate();
                            let selected = self.selected_test == Some(idx);
                            let border_override = (!eval.is_valid()).then_some(theme::STATUS_FAIL);

                            let mut select_this = false;
                            theme::selectable_card_frame(ui, selected, border_override).show(
                                ui,
                                |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal_wrapped(|ui| {
                                        if ui
                                            .selectable_label(
                                                selected,
                                                RichText::new(&test.name).strong(),
                                            )
                                            .clicked()
                                        {
                                            select_this = true;
                                        }
                                        theme::badge(ui, test.source.label(), theme::STATUS_INFO);
                                    });
                                    ui.add_space(2.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(format!("{} steps", test.actions.len()))
                                                .color(secondary)
                                                .size(11.5),
                                        );
                                        if let Some((bad_idx, _)) = &eval.first_invalid_step {
                                            theme::badge(
                                                ui,
                                                &format!("Illegal @ #{bad_idx}"),
                                                theme::STATUS_FAIL,
                                            );
                                        } else if !eval.changed_prediction_steps.is_empty() {
                                            theme::badge(
                                                ui,
                                                &format!(
                                                    "{} changed",
                                                    eval.changed_prediction_steps.len()
                                                ),
                                                theme::STATUS_WARN,
                                            );
                                        }
                                    });
                                    if test.edited_from_generation.is_some() {
                                        ui.label(
                                            RichText::new(
                                                "Edited from generated seed (seed cleared)",
                                            )
                                            .italics()
                                            .color(secondary)
                                            .size(11.0),
                                        );
                                    }
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        if ui.small_button("Duplicate").clicked() {
                                            dup_idx = Some(idx);
                                        }
                                        if ui.small_button("Remove").clicked() {
                                            remove_idx = Some(idx);
                                        }
                                    });
                                },
                            );

                            if select_this {
                                self.selected_test = Some(idx);
                                self.selected_plan_step = None;
                                self.draft_action = None;
                                self.selected_schema_idx = None;
                            }
                            ui.add_space(4.0);
                        }
                    });

                if let Some(i) = dup_idx {
                    self.selected_test = self.plan.duplicate_test(i);
                }
                if let Some(i) = remove_idx {
                    self.plan.remove_test(i);
                    self.selected_test = if self.plan.tests.is_empty() {
                        None
                    } else {
                        Some(i.min(self.plan.tests.len() - 1))
                    };
                    self.draft_action = None;
                    self.selected_schema_idx = None;
                }
            });

            // Center column: Selected Test Steps + Predicted State Preview.
            cols[1].vertical(|ui| {
                let Some(sel) = self.selected_test else {
                    ui.label(
                        RichText::new("Select or create a test in the plan queue.")
                            .color(secondary),
                    );
                    return;
                };
                let Some(test) = self.plan.tests.get_mut(sel) else {
                    return;
                };

                ui.horizontal(|ui| {
                    ui.label(RichText::new("Name:").color(secondary));
                    ui.text_edit_singleline(&mut test.name);
                });
                ui.add_space(4.0);

                let eval = test.evaluate();
                if let Some((bad_idx, reason)) = &eval.first_invalid_step {
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(239, 68, 68, 26))
                        .stroke(Stroke::new(1.0_f32, theme::STATUS_FAIL))
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "First invalidated step #{bad_idx}: {reason}"
                                    ))
                                    .color(theme::STATUS_FAIL)
                                    .strong()
                                    .size(12.0),
                                )
                                .wrap(),
                            );
                            if ui
                                .small_button(format!("Truncate from #{bad_idx}"))
                                .clicked()
                            {
                                test.truncate_from(*bad_idx);
                            }
                        });
                    ui.add_space(4.0);
                }

                let mut move_up = None;
                let mut move_down = None;
                let mut delete_step = None;

                if let Some(s_idx) = self.selected_plan_step
                    && s_idx >= eval.steps.len()
                {
                    self.selected_plan_step = eval.steps.len().checked_sub(1);
                }

                egui::ScrollArea::vertical()
                    .id_salt("plan_steps_scroll")
                    .max_height(380.0)
                    .show(ui, |ui| {
                        for step in &eval.steps {
                            let is_step_selected = self.selected_plan_step == Some(step.index);
                            let (border_override, status_note) = match &step.status {
                                PlanStepStatus::Illegal { reason } => (
                                    Some(theme::STATUS_FAIL),
                                    Some((format!("Illegal: {reason}"), theme::STATUS_FAIL)),
                                ),
                                PlanStepStatus::Legal {
                                    prediction_changed: Some((old, new)),
                                } => (
                                    Some(theme::STATUS_WARN),
                                    Some((
                                        format!("Prediction changed: {old} -> {new}"),
                                        theme::STATUS_WARN,
                                    )),
                                ),
                                PlanStepStatus::Legal {
                                    prediction_changed: None,
                                } => (None, None),
                            };
                            let mut select_step = false;
                            theme::selectable_card_frame(ui, is_step_selected, border_override)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        if ui
                                            .selectable_label(
                                                is_step_selected,
                                                RichText::new(format!("Step #{}", step.index))
                                                    .monospace()
                                                    .strong(),
                                            )
                                            .clicked()
                                        {
                                            select_step = true;
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui.small_button("x").clicked() {
                                                    delete_step = Some(step.index);
                                                }
                                                if ui.small_button("Down").clicked() {
                                                    move_down = Some(step.index);
                                                }
                                                if ui.small_button("Up").clicked() {
                                                    move_up = Some(step.index);
                                                }
                                            },
                                        );
                                    });
                                    let cmd_resp = ui.add(
                                        egui::Label::new(
                                            RichText::new(&step.cli_command).monospace().size(11.5),
                                        )
                                        .wrap()
                                        .sense(egui::Sense::click()),
                                    );
                                    if cmd_resp.clicked() {
                                        select_step = true;
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "Predicted: {}",
                                            step.predicted_outcome
                                        ))
                                        .color(secondary)
                                        .size(11.0),
                                    );
                                    if let Some((note, col)) = status_note {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(note).color(col).size(11.0),
                                            )
                                            .wrap(),
                                        );
                                    }
                                });
                            if select_step {
                                self.selected_plan_step = Some(step.index);
                            }
                            ui.add_space(4.0);
                        }
                    });

                if let Some(i) = move_up {
                    test.move_action_up(i);
                    if self.selected_plan_step == Some(i) && i > 0 {
                        self.selected_plan_step = Some(i - 1);
                    }
                }
                if let Some(i) = move_down {
                    test.move_action_down(i);
                    if self.selected_plan_step == Some(i) && i + 1 < test.actions.len() {
                        self.selected_plan_step = Some(i + 1);
                    }
                }
                if let Some(i) = delete_step {
                    test.remove_action(i);
                }

                ui.add_space(8.0);
                let (preview_title, preview_state) = match self
                    .selected_plan_step
                    .and_then(|idx| eval.steps.get(idx))
                {
                    Some(step) => (
                        format!("Predicted State at Step #{}", step.index),
                        &step.next_state,
                    ),
                    None if eval.steps.is_empty() => (
                        "Predicted State (Initial - no steps yet)".to_string(),
                        &eval.end_state,
                    ),
                    None => (
                        format!(
                            "Predicted State at Step #{} (click any step above to inspect)",
                            eval.steps.len() - 1
                        ),
                        &eval.end_state,
                    ),
                };
                if self.selected_plan_step.is_some() {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Inspecting selected step")
                                .color(secondary)
                                .size(11.0),
                        );
                        if ui.small_button("Follow latest step").clicked() {
                            self.selected_plan_step = None;
                        }
                    });
                }
                let map = diagrams::expected_state_map(preview_state);
                diagrams::lifecycle_diagram(ui, &preview_title, &map);

                let empty_bad = std::collections::BTreeSet::new();
                for (vm_name, vm) in &preview_state.vms {
                    if vm.snapshots.is_empty() {
                        continue;
                    }
                    let parents: BTreeMap<String, Option<String>> = vm
                        .snapshots
                        .iter()
                        .map(|(k, s)| (k.clone(), s.parent.clone()))
                        .collect();
                    ui.add_space(4.0);
                    diagrams::snapshot_tree_diagram(
                        ui,
                        &format!("Snapshot Tree ({vm_name}; * = head)"),
                        &parents,
                        vm.head_snapshot.as_deref(),
                        &empty_bad,
                    );
                }
            });

            // Right column: Model-Assisted Builder (clickable + parameter editor) | Generate Suite.
            cols[2].vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(
                        &mut self.builder_tab,
                        BuilderTab::ModelAssisted,
                        "Model-Assisted Builder",
                    );
                    ui.selectable_value(
                        &mut self.builder_tab,
                        BuilderTab::GenerateSuite,
                        "Generate Suite",
                    );
                });
                ui.separator();

                match self.builder_tab {
                    BuilderTab::ModelAssisted => {
                        let Some(sel) = self.selected_test else {
                            ui.label(RichText::new("Select a test first.").color(secondary));
                            return;
                        };
                        let Some(test) = self.plan.tests.get_mut(sel) else {
                            return;
                        };
                        let eval = test.evaluate();

                        // Interactive parameter editor when a schema card is clicked.
                        let mut add_draft = false;
                        let mut clear_draft = false;
                        if let Some(draft) = &mut self.draft_action {
                            theme::selectable_card_frame(ui, true, None).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "Configure Parameters ({:?})",
                                            draft.family()
                                        ))
                                        .strong()
                                        .size(13.0),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.small_button("Close").clicked() {
                                                clear_draft = true;
                                            }
                                        },
                                    );
                                });
                                ui.add_space(4.0);
                                render_action_parameter_editor(ui, draft, &eval.end_state);

                                let cli_preview = format!(
                                    "multipass {}",
                                    draft.to_cli_args(&test.config.pinned_image).join(" ")
                                );
                                let pred = predict(&eval.end_state, draft);
                                let legality = check_action_legality(
                                    &eval.end_state,
                                    draft,
                                    &pred,
                                    &test.config,
                                );

                                ui.add_space(6.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&cli_preview).monospace().size(11.5),
                                    )
                                    .wrap(),
                                );
                                ui.label(
                                    RichText::new(format!("Predicted: {}", pred.outcome))
                                        .color(secondary)
                                        .size(11.5),
                                );
                                if let Err(err) = &legality {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("Legality warning: {err}"))
                                                .color(theme::STATUS_FAIL)
                                                .size(11.0),
                                        )
                                        .wrap(),
                                    );
                                }
                                ui.add_space(6.0);
                                if ui.button("+ Add Configured Step").clicked() {
                                    add_draft = true;
                                }
                            });
                            ui.add_space(6.0);
                        }
                        if add_draft && let Some(act) = self.draft_action.take() {
                            test.append_action(act);
                            self.selected_schema_idx = None;
                        } else if clear_draft {
                            self.draft_action = None;
                            self.selected_schema_idx = None;
                        }

                        ui.label(
                            RichText::new(format!(
                                "Legal Next Actions ({} schemas grouped by command):",
                                eval.legal_next_schemas.len()
                            ))
                            .strong()
                            .size(12.5),
                        );
                        ui.label(
                            RichText::new(
                                "+ Add auto-fills sensible random values; Configure opens parameters.",
                            )
                            .color(secondary)
                            .size(11.0),
                        );
                        ui.add_space(4.0);

                        // Group legal schemas by CommandFamily in canonical order.
                        let mut grouped: BTreeMap<CommandFamily, Vec<usize>> = BTreeMap::new();
                        for (idx, s) in eval.legal_next_schemas.iter().enumerate() {
                            grouped.entry(s.family).or_default().push(idx);
                        }

                        let mut quick_append_schema_idx: Option<usize> = None;
                        let mut select_schema_idx: Option<usize> = None;
                        egui::ScrollArea::vertical()
                            .id_salt("schemas_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for (group_pos, (family, indices)) in grouped.iter().enumerate() {
                                    let valid_count = indices
                                        .iter()
                                        .filter(|&&i| {
                                            eval.legal_next_schemas[i].class
                                                == ScenarioClass::Valid
                                        })
                                        .count();
                                    let header = if valid_count > 0 {
                                        format!(
                                            "{} ({} options, {} valid)",
                                            family_display_name(*family),
                                            indices.len(),
                                            valid_count
                                        )
                                    } else {
                                        format!(
                                            "{} ({} options)",
                                            family_display_name(*family),
                                            indices.len()
                                        )
                                    };
                                    egui::CollapsingHeader::new(RichText::new(header).strong())
                                        .id_salt(("schema_group", *family))
                                        .default_open(group_pos == 0)
                                        .show(ui, |ui| {
                                            for &idx in indices {
                                                let s = &eval.legal_next_schemas[idx];
                                                let class_color = match s.class {
                                                    ScenarioClass::Valid => theme::STATUS_PASS,
                                                    ScenarioClass::Idempotent => theme::STATUS_INFO,
                                                    ScenarioClass::Negative => theme::STATUS_WARN,
                                                };
                                                let is_selected =
                                                    self.selected_schema_idx == Some(idx);
                                                theme::selectable_card_frame(ui, is_selected, None)
                                                    .show(ui, |ui| {
                                                        ui.set_width(ui.available_width());
                                                        ui.horizontal_wrapped(|ui| {
                                                            theme::badge(
                                                                ui,
                                                                &format!("{:?}", s.class),
                                                                class_color,
                                                            );
                                                            ui.label(
                                                                RichText::new(format!(
                                                                    "-> {}",
                                                                    s.predicted_outcome
                                                                ))
                                                                .color(secondary)
                                                                .size(11.0),
                                                            );
                                                        });
                                                        ui.add_space(3.0);
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&s.cli_command)
                                                                    .monospace()
                                                                    .size(11.5),
                                                            )
                                                            .wrap(),
                                                        );
                                                        ui.add_space(4.0);
                                                        ui.horizontal_wrapped(|ui| {
                                                            if ui.small_button("+ Add").clicked() {
                                                                quick_append_schema_idx = Some(idx);
                                                            }
                                                            if ui
                                                                .small_button("Configure")
                                                                .clicked()
                                                            {
                                                                select_schema_idx = Some(idx);
                                                            }
                                                        });
                                                    });
                                                ui.add_space(4.0);
                                            }
                                        });
                                }
                            });

                        if let Some(idx) = quick_append_schema_idx {
                            let s = &eval.legal_next_schemas[idx];
                            let random_action = instantiate(
                                &s.schema,
                                &eval.end_state,
                                &test.config,
                                &mut self.quick_rng,
                                &mut self.name_alloc,
                            );
                            test.append_action(random_action);
                        } else if let Some(idx) = select_schema_idx {
                            let s = &eval.legal_next_schemas[idx];
                            let initial_draft = instantiate(
                                &s.schema,
                                &eval.end_state,
                                &test.config,
                                &mut self.quick_rng,
                                &mut self.name_alloc,
                            );
                            self.selected_schema_idx = Some(idx);
                            self.draft_action = Some(initial_draft);
                        }
                    }
                    BuilderTab::GenerateSuite => {
                        egui::Grid::new("gen_suite_grid")
                            .spacing([10.0, 6.0])
                            .show(ui, |ui| {
                                ui.label("Base seed:");
                                ui.add(egui::DragValue::new(&mut self.gen_base_seed));
                                ui.end_row();

                                ui.label("Tests to add:");
                                ui.add(egui::DragValue::new(&mut self.gen_count).range(1..=25));
                                ui.end_row();

                                ui.label("Steps per test:");
                                ui.add(egui::DragValue::new(&mut self.gen_steps).range(1..=100));
                                ui.end_row();

                                ui.label("Strategy:");
                                ui.horizontal(|ui| {
                                    ui.selectable_value(
                                        &mut self.gen_strategy,
                                        ExplorationStrategy::CoverageGuided,
                                        "Coverage",
                                    );
                                    ui.selectable_value(
                                        &mut self.gen_strategy,
                                        ExplorationStrategy::Balanced,
                                        "Balanced",
                                    );
                                });
                                ui.end_row();
                            });

                        ui.add_space(8.0);
                        if ui.button("Generate Independent Tests into Plan").clicked() {
                            let specs = TestPlan::build_independent_specs(
                                self.gen_base_seed,
                                self.gen_count,
                                self.gen_steps,
                                self.gen_strategy,
                                ScenarioWeights::default(),
                                default_config,
                            );
                            match self.plan.generate_suite(&specs) {
                                Ok(_) => {
                                    self.gen_error = None;
                                    self.selected_test = self.plan.tests.len().checked_sub(1);
                                    self.draft_action = None;
                                    self.selected_schema_idx = None;
                                }
                                Err(err) => {
                                    self.gen_error = Some(err);
                                }
                            }
                        }

                        if let Some(err) = &self.gen_error {
                            ui.add(
                                egui::Label::new(RichText::new(err).color(theme::STATUS_FAIL))
                                    .wrap(),
                            );
                        }
                        if let Some(summary) = &self.plan.last_suite_summary {
                            ui.add_space(8.0);
                            theme::card_frame(ui).show(ui, |ui| {
                                ui.label(
                                    RichText::new("Read-Only Aggregated Planned Coverage").strong(),
                                );
                                ui.label(format!(
                                    "Generated {} independent tests ({} total steps)",
                                    summary.generated_count, summary.total_steps
                                ));
                                ui.label(format!(
                                    "Planned coverage atoms: {} / {}",
                                    summary.unique_atoms_covered, summary.target_atoms
                                ));
                            });
                        }
                    }
                }
            });
        });

        proceed_to_execute
    }
}

fn family_display_name(family: CommandFamily) -> &'static str {
    match family {
        CommandFamily::Launch => "launch",
        CommandFamily::Clone => "clone",
        CommandFamily::Start => "start",
        CommandFamily::Stop => "stop",
        CommandFamily::Suspend => "suspend",
        CommandFamily::Restart => "restart",
        CommandFamily::Snapshot => "snapshot",
        CommandFamily::Restore => "restore",
        CommandFamily::DeleteInstance => "delete (instance)",
        CommandFamily::DeleteSnapshot => "delete (snapshot)",
    }
}

fn render_action_parameter_editor(
    ui: &mut egui::Ui,
    action: &mut MultipassAction,
    state: &MultipassState,
) {
    let existing_vms: Vec<String> = state.vms.keys().cloned().collect();
    match action {
        MultipassAction::Launch { vm, spec } => {
            egui::Grid::new("param_launch_grid")
                .spacing([8.0, 5.0])
                .show(ui, |ui| {
                    ui.label("VM name:");
                    ui.text_edit_singleline(vm);
                    ui.end_row();

                    ui.label("CPUs:");
                    ui.add(egui::DragValue::new(&mut spec.cpus).range(0..=32));
                    ui.end_row();

                    ui.label("Memory (MiB):");
                    ui.add(
                        egui::DragValue::new(&mut spec.memory_mib)
                            .range(0..=65536)
                            .speed(128),
                    );
                    ui.end_row();

                    ui.label("Disk (MiB):");
                    ui.add(
                        egui::DragValue::new(&mut spec.disk_mib)
                            .range(0..=262144)
                            .speed(512),
                    );
                    ui.end_row();
                });
        }
        MultipassAction::Clone { source, name } => {
            egui::Grid::new("param_clone_grid")
                .spacing([8.0, 5.0])
                .show(ui, |ui| {
                    ui.label("Source VM:");
                    edit_vm_field(ui, source, &existing_vms);
                    ui.end_row();

                    ui.label("Destination (optional):");
                    let mut name_buf = name.clone().unwrap_or_default();
                    if ui.text_edit_singleline(&mut name_buf).changed() {
                        *name = if name_buf.trim().is_empty() {
                            None
                        } else {
                            Some(name_buf)
                        };
                    }
                    ui.end_row();
                });
        }
        MultipassAction::Start { targets } | MultipassAction::Suspend { targets } => {
            edit_target_selector(ui, targets, &existing_vms);
        }
        MultipassAction::Stop { targets, force } => {
            edit_target_selector(ui, targets, &existing_vms);
            ui.checkbox(force, "--force");
        }
        MultipassAction::Restart {
            targets,
            running_only,
        } => {
            edit_target_selector(ui, targets, &existing_vms);
            ui.checkbox(running_only, "--running-only");
        }
        MultipassAction::DeleteInstances { targets, force } => {
            edit_target_selector(ui, targets, &existing_vms);
            ui.checkbox(force, "--force (purge)");
        }
        MultipassAction::Snapshot {
            vm,
            name,
            comment,
            restart,
        } => {
            egui::Grid::new("param_snap_grid")
                .spacing([8.0, 5.0])
                .show(ui, |ui| {
                    ui.label("VM:");
                    edit_vm_field(ui, vm, &existing_vms);
                    ui.end_row();

                    ui.label("Name (optional):");
                    let mut name_buf = name.clone().unwrap_or_default();
                    if ui.text_edit_singleline(&mut name_buf).changed() {
                        *name = if name_buf.trim().is_empty() {
                            None
                        } else {
                            Some(name_buf)
                        };
                    }
                    ui.end_row();

                    ui.label("Comment (optional):");
                    let mut comment_buf = comment.clone().unwrap_or_default();
                    if ui.text_edit_singleline(&mut comment_buf).changed() {
                        *comment = if comment_buf.trim().is_empty() {
                            None
                        } else {
                            Some(comment_buf)
                        };
                    }
                    ui.end_row();
                });
            ui.checkbox(restart, "--restart");
        }
        MultipassAction::Restore {
            vm,
            snapshot,
            destructive,
        } => {
            let snaps: Vec<String> = state
                .vms
                .get(vm.as_str())
                .map(|v| v.snapshots.keys().cloned().collect())
                .unwrap_or_default();
            egui::Grid::new("param_restore_grid")
                .spacing([8.0, 5.0])
                .show(ui, |ui| {
                    ui.label("VM:");
                    edit_vm_field(ui, vm, &existing_vms);
                    ui.end_row();

                    ui.label("Snapshot:");
                    edit_snap_field(ui, snapshot, &snaps);
                    ui.end_row();
                });
            ui.checkbox(destructive, "--destructive");
        }
        MultipassAction::DeleteSnapshot {
            vm,
            snapshot,
            force,
        } => {
            let snaps: Vec<String> = state
                .vms
                .get(vm.as_str())
                .map(|v| v.snapshots.keys().cloned().collect())
                .unwrap_or_default();
            egui::Grid::new("param_del_snap_grid")
                .spacing([8.0, 5.0])
                .show(ui, |ui| {
                    ui.label("VM:");
                    edit_vm_field(ui, vm, &existing_vms);
                    ui.end_row();

                    ui.label("Snapshot:");
                    edit_snap_field(ui, snapshot, &snaps);
                    ui.end_row();
                });
            ui.checkbox(force, "--force");
        }
    }
}

fn edit_vm_field(ui: &mut egui::Ui, vm: &mut String, existing_vms: &[String]) {
    ui.horizontal_wrapped(|ui| {
        ui.add(egui::TextEdit::singleline(vm).desired_width(120.0));
        for candidate in existing_vms {
            if ui.small_button(candidate).clicked() {
                *vm = candidate.clone();
            }
        }
    });
}

fn edit_snap_field(ui: &mut egui::Ui, snap: &mut String, existing_snaps: &[String]) {
    ui.horizontal_wrapped(|ui| {
        ui.add(egui::TextEdit::singleline(snap).desired_width(120.0));
        for candidate in existing_snaps {
            if ui.small_button(candidate).clicked() {
                *snap = candidate.clone();
            }
        }
    });
}

fn edit_target_selector(ui: &mut egui::Ui, targets: &mut TargetSelector, existing_vms: &[String]) {
    let mut is_all = matches!(targets, TargetSelector::All);
    if ui.checkbox(&mut is_all, "--all").changed() {
        *targets = if is_all {
            TargetSelector::All
        } else {
            let default_name = existing_vms
                .first()
                .cloned()
                .unwrap_or_else(|| "vm1".to_string());
            TargetSelector::Names(vec![default_name])
        };
    }
    if let TargetSelector::Names(names) = targets {
        let mut joined = names.join(", ");
        ui.horizontal_wrapped(|ui| {
            ui.label("Targets:");
            if ui
                .add(egui::TextEdit::singleline(&mut joined).desired_width(160.0))
                .changed()
            {
                *names = joined
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        });
        if !existing_vms.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label("Existing VMs:");
                for vm in existing_vms {
                    if ui.small_button(vm).clicked() && !names.contains(vm) {
                        names.push(vm.clone());
                    }
                }
            });
        }
    }
}
