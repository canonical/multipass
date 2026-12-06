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

use crate::engine::plan::TestPlan;
use crate::ui::theme;
use egui::RichText;
use multipass_pbt::model::ModelConfig;

#[derive(Default)]
pub struct OptionsView {
    pub model_config: ModelConfig,
    pub status_message: Option<String>,
}

impl OptionsView {
    pub fn show(&mut self, ui: &mut egui::Ui, plan: &mut TestPlan, selected_test: Option<usize>) {
        let secondary = theme::secondary_text_color(ui);

        egui::ScrollArea::vertical()
            .id_salt("options_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                theme::card_frame(ui).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("ModelConfig Options")
                                .strong()
                                .size(16.0),
                        );
                        ui.separator();
                        match self.model_config.validate() {
                            Ok(()) if !self.model_config.pinned_image.trim().is_empty() => {
                                theme::badge(ui, "Valid ModelConfig", theme::STATUS_PASS);
                            }
                            Ok(()) => {
                                theme::badge(
                                    ui,
                                    "Invalid: pinned_image must not be empty",
                                    theme::STATUS_FAIL,
                                );
                            }
                            Err(err) => {
                                theme::badge(
                                    ui,
                                    &format!("Invalid: {err}"),
                                    theme::STATUS_FAIL,
                                );
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "New manual tests and generated suites use this ModelConfig automatically. You can also apply it to existing planned tests below.",
                        )
                        .color(secondary)
                        .size(12.0),
                    );
                });

                ui.add_space(10.0);

                ui.columns(2, |cols| {
                    cols[0].vertical(|ui| {
                        theme::card_frame(ui).show(ui, |ui| {
                            ui.label(RichText::new("Instances & Resource Bounds").strong().size(13.5));
                            ui.add_space(6.0);
                            egui::Grid::new("options_resources_grid")
                                .spacing([12.0, 8.0])
                                .show(ui, |ui| {
                                    ui.label("Pinned image:");
                                    ui.add(
                                        egui::TextEdit::singleline(
                                            &mut self.model_config.pinned_image,
                                        )
                                        .desired_width(160.0),
                                    );
                                    ui.end_row();

                                    ui.label("Max total instances:");
                                    ui.add(
                                        egui::DragValue::new(&mut self.model_config.max_instances)
                                            .range(1..=32),
                                    );
                                    ui.end_row();

                                    ui.label("Max running instances:");
                                    ui.add(
                                        egui::DragValue::new(
                                            &mut self.model_config.max_running_instances,
                                        )
                                        .range(1..=32),
                                    );
                                    ui.end_row();

                                    ui.label("Min CPUs:");
                                    ui.add(
                                        egui::DragValue::new(&mut self.model_config.min_cpus)
                                            .range(1..=32),
                                    );
                                    ui.end_row();

                                    ui.label("Max CPUs:");
                                    ui.add(
                                        egui::DragValue::new(&mut self.model_config.max_cpus)
                                            .range(1..=32),
                                    );
                                    ui.end_row();

                                    ui.label("Min memory (MiB):");
                                    ui.add(
                                        egui::DragValue::new(&mut self.model_config.min_memory_mib)
                                            .range(512..=65536)
                                            .speed(128),
                                    );
                                    ui.end_row();

                                    ui.label("Max memory (MiB):");
                                    ui.add(
                                        egui::DragValue::new(&mut self.model_config.max_memory_mib)
                                            .range(512..=65536)
                                            .speed(128),
                                    );
                                    ui.end_row();

                                    ui.label("Min disk (MiB):");
                                    ui.add(
                                        egui::DragValue::new(&mut self.model_config.min_disk_mib)
                                            .range(1024..=262144)
                                            .speed(512),
                                    );
                                    ui.end_row();

                                    ui.label("Max disk (MiB):");
                                    ui.add(
                                        egui::DragValue::new(&mut self.model_config.max_disk_mib)
                                            .range(1024..=262144)
                                            .speed(512),
                                    );
                                    ui.end_row();

                                    ui.label("Resource step (MiB):");
                                    ui.add(
                                        egui::DragValue::new(
                                            &mut self.model_config.resource_step_mib,
                                        )
                                        .range(1..=4096)
                                        .speed(64),
                                    );
                                    ui.end_row();

                                    ui.label("Max snapshots per VM:");
                                    ui.add(
                                        egui::DragValue::new(
                                            &mut self.model_config.max_snapshots_per_vm,
                                        )
                                        .range(0..=32),
                                    );
                                    ui.end_row();
                                });
                        });
                    });

                    cols[1].vertical(|ui| {
                        theme::card_frame(ui).show(ui, |ui| {
                            ui.label(
                                RichText::new("Capabilities & Scenario Classes")
                                    .strong()
                                    .size(13.5),
                            );
                            ui.add_space(6.0);
                            ui.checkbox(
                                &mut self.model_config.enable_multi_target,
                                "Enable multi-target batches & --all",
                            );
                            ui.checkbox(
                                &mut self.model_config.supports_suspend,
                                "Backend supports suspend",
                            );
                            ui.checkbox(
                                &mut self.model_config.supports_snapshots,
                                "Backend supports snapshots / restore",
                            );
                            ui.separator();
                            ui.checkbox(
                                &mut self.model_config.include_idempotent,
                                "Include Idempotent (no-op) schemas",
                            );
                            ui.checkbox(
                                &mut self.model_config.include_negative,
                                "Include Negative (expected-rejection) schemas",
                            );
                        });

                        ui.add_space(10.0);
                        theme::card_frame(ui).show(ui, |ui| {
                            ui.label(RichText::new("Apply & Reset").strong().size(13.5));
                            ui.add_space(6.0);
                            let is_valid = self.model_config.validate().is_ok()
                                && !self.model_config.pinned_image.trim().is_empty();

                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Reset to Defaults").clicked() {
                                    self.model_config = ModelConfig::default();
                                    self.status_message =
                                        Some("ModelConfig reset to defaults.".to_string());
                                }
                                if ui
                                    .add_enabled(
                                        is_valid && selected_test.is_some(),
                                        egui::Button::new("Apply to Selected Test"),
                                    )
                                    .clicked()
                                    && let Some(idx) = selected_test
                                    && let Some(test) = plan.tests.get_mut(idx)
                                {
                                    test.config = self.model_config.clone();
                                    self.status_message = Some(format!(
                                        "Applied ModelConfig to `{}`.",
                                        test.name
                                    ));
                                }
                                if ui
                                    .add_enabled(
                                        is_valid && !plan.tests.is_empty(),
                                        egui::Button::new("Apply to All Planned Tests"),
                                    )
                                    .clicked()
                                {
                                    let n = plan.tests.len();
                                    for test in &mut plan.tests {
                                        test.config = self.model_config.clone();
                                    }
                                    self.status_message = Some(format!(
                                        "Applied ModelConfig to all {n} planned test(s)."
                                    ));
                                }
                            });

                            if let Some(msg) = &self.status_message {
                                ui.add_space(6.0);
                                ui.label(RichText::new(msg).color(theme::STATUS_PASS).size(12.0));
                            }
                        });
                    });
                });
            });
    }
}
