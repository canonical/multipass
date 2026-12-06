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

use multipass_pbt::generation::{
    CoverageReport, ExplorationStrategy, Generator, GeneratorConfig, derive_case_seed,
};
use multipass_pbt::model::{
    ActionSchema, CommandFamily, ExpectedOutcome, ModelConfig, MultipassAction, MultipassState,
    ScenarioClass, action_schemas, check_action_legality, instantiate_probe, predict,
};
use multipass_pbt::trace::{GenerationMetadata, ScenarioWeights, TraceArtifact};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannedTestSource {
    Manual,
    Generated,
    Imported,
}

impl PlannedTestSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::Generated => "Generated",
            Self::Imported => "Imported",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlannedTest {
    pub id: u64,
    pub name: String,
    pub source: PlannedTestSource,
    pub config: ModelConfig,
    pub actions: Vec<MultipassAction>,
    /// Present only while the action list matches the originally generated walk verbatim.
    /// Cleared immediately on any manual edit, insertion, deletion, or reorder.
    pub generation: Option<GenerationMetadata>,
    /// Read-only provenance retained after a generated test is edited so the user can still
    /// see where it came from without exporting a false regeneration claim.
    pub edited_from_generation: Option<GenerationMetadata>,
    /// Predicted outcomes recorded before the most recent edit, used to highlight legal
    /// steps whose predicted outcome changed (e.g., `Success` -> `Rejected(MissingInstance)`).
    baseline_outcomes: Vec<Option<ExpectedOutcome>>,
}

impl PlannedTest {
    pub fn new_manual(id: u64, name: impl Into<String>, config: ModelConfig) -> Self {
        Self {
            id,
            name: name.into(),
            source: PlannedTestSource::Manual,
            config,
            actions: Vec::new(),
            generation: None,
            edited_from_generation: None,
            baseline_outcomes: Vec::new(),
        }
    }

    pub fn from_trace(id: u64, name: impl Into<String>, trace: &TraceArtifact) -> Self {
        let baseline_outcomes = compute_predicted_outcomes(&trace.actions);
        Self {
            id,
            name: name.into(),
            source: if trace.generation.is_some() {
                PlannedTestSource::Generated
            } else {
                PlannedTestSource::Imported
            },
            config: trace.config.clone(),
            actions: trace.actions.clone(),
            generation: trace.generation.clone(),
            edited_from_generation: None,
            baseline_outcomes: baseline_outcomes.into_iter().map(Some).collect(),
        }
    }

    fn mark_edited(&mut self) {
        if let Some(gen_meta) = self.generation.take() {
            self.edited_from_generation = Some(gen_meta);
        }
    }

    pub fn append_action(&mut self, action: MultipassAction) {
        self.mark_edited();
        self.actions.push(action);
        self.baseline_outcomes.push(None);
    }

    pub fn remove_action(&mut self, idx: usize) {
        if idx < self.actions.len() {
            self.mark_edited();
            self.actions.remove(idx);
            if idx < self.baseline_outcomes.len() {
                self.baseline_outcomes.remove(idx);
            }
        }
    }

    pub fn move_action_up(&mut self, idx: usize) {
        if idx > 0 && idx < self.actions.len() {
            self.mark_edited();
            self.actions.swap(idx - 1, idx);
            if idx < self.baseline_outcomes.len() {
                self.baseline_outcomes.swap(idx - 1, idx);
            }
        }
    }

    pub fn move_action_down(&mut self, idx: usize) {
        if idx + 1 < self.actions.len() {
            self.mark_edited();
            self.actions.swap(idx, idx + 1);
            if idx + 1 < self.baseline_outcomes.len() {
                self.baseline_outcomes.swap(idx, idx + 1);
            }
        }
    }

    pub fn replace_action(&mut self, idx: usize, action: MultipassAction) {
        if idx < self.actions.len() {
            self.mark_edited();
            self.actions[idx] = action;
            if idx < self.baseline_outcomes.len() {
                self.baseline_outcomes[idx] = None;
            }
        }
    }

    pub fn truncate_from(&mut self, idx: usize) {
        if idx < self.actions.len() {
            self.mark_edited();
            self.actions.truncate(idx);
            self.baseline_outcomes.truncate(idx);
        }
    }

    pub fn evaluate(&self) -> PlanEvaluation {
        let mut state = MultipassState::new();
        let mut steps = Vec::with_capacity(self.actions.len());
        let mut first_invalid_step: Option<(usize, String)> = None;
        let mut changed_prediction_steps = Vec::new();
        let mut valid_prefix_end_state = state.clone();

        for (index, action) in self.actions.iter().enumerate() {
            let cli_command = format!(
                "multipass {}",
                action.to_cli_args(&self.config.pinned_image).join(" ")
            );
            let prediction = predict(&state, action);
            let legality = check_action_legality(&state, action, &prediction, &self.config);
            let baseline = self.baseline_outcomes.get(index).copied().flatten();
            let prediction_changed = match baseline {
                Some(prev) if prev != prediction.outcome => Some((prev, prediction.outcome)),
                _ => None,
            };

            let status = match legality {
                Ok(_) => {
                    if prediction_changed.is_some() {
                        changed_prediction_steps.push(index);
                    }
                    PlanStepStatus::Legal { prediction_changed }
                }
                Err(err) => {
                    let reason = err.to_string();
                    if first_invalid_step.is_none() {
                        first_invalid_step = Some((index, reason.clone()));
                    }
                    PlanStepStatus::Illegal { reason }
                }
            };

            state = prediction.next_state.clone();
            if first_invalid_step.is_none() {
                valid_prefix_end_state = state.clone();
            }

            steps.push(PlanStepEvaluation {
                index,
                action: action.clone(),
                cli_command,
                predicted_outcome: prediction.outcome,
                next_state: prediction.next_state,
                status,
            });
        }

        let legal_next_schemas = build_schema_suggestions(&valid_prefix_end_state, &self.config);

        PlanEvaluation {
            steps,
            first_invalid_step,
            changed_prediction_steps,
            end_state: valid_prefix_end_state,
            legal_next_schemas,
        }
    }

    pub fn to_planned_trace(&self) -> Result<TraceArtifact, String> {
        TraceArtifact::new_planned(
            self.config.clone(),
            self.actions.clone(),
            self.generation.clone(),
        )
        .map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanStepStatus {
    Legal {
        prediction_changed: Option<(ExpectedOutcome, ExpectedOutcome)>,
    },
    Illegal {
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub struct PlanStepEvaluation {
    pub index: usize,
    pub action: MultipassAction,
    pub cli_command: String,
    pub predicted_outcome: ExpectedOutcome,
    pub next_state: MultipassState,
    pub status: PlanStepStatus,
}

#[derive(Debug, Clone)]
pub struct SchemaSuggestion {
    pub schema: ActionSchema,
    pub family: CommandFamily,
    pub class: ScenarioClass,
    pub probe_action: MultipassAction,
    pub cli_command: String,
    pub predicted_outcome: ExpectedOutcome,
}

#[derive(Debug, Clone)]
pub struct PlanEvaluation {
    pub steps: Vec<PlanStepEvaluation>,
    pub first_invalid_step: Option<(usize, String)>,
    pub changed_prediction_steps: Vec<usize>,
    pub end_state: MultipassState,
    pub legal_next_schemas: Vec<SchemaSuggestion>,
}

impl PlanEvaluation {
    pub fn is_valid(&self) -> bool {
        self.first_invalid_step.is_none()
    }
}

#[derive(Debug, Clone)]
pub struct SuiteCaseSpec {
    pub name: String,
    pub config: ModelConfig,
    pub seed: u64,
    pub steps: usize,
    pub strategy: ExplorationStrategy,
    pub weights: ScenarioWeights,
}

#[derive(Debug, Clone)]
pub struct SuiteGenerationSummary {
    pub generated_count: usize,
    pub total_steps: usize,
    pub unique_atoms_covered: usize,
    pub target_atoms: usize,
}

#[derive(Debug, Default)]
pub struct TestPlan {
    pub tests: Vec<PlannedTest>,
    next_id: u64,
    pub last_suite_summary: Option<SuiteGenerationSummary>,
}

impl TestPlan {
    pub fn new() -> Self {
        Self {
            tests: Vec::new(),
            next_id: 1,
            last_suite_summary: None,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn add_manual_test(&mut self, name: impl Into<String>, config: ModelConfig) -> usize {
        let id = self.alloc_id();
        self.tests.push(PlannedTest::new_manual(id, name, config));
        self.tests.len() - 1
    }

    pub fn add_from_trace(&mut self, name: impl Into<String>, trace: &TraceArtifact) -> usize {
        let id = self.alloc_id();
        self.tests.push(PlannedTest::from_trace(id, name, trace));
        self.tests.len() - 1
    }

    pub fn duplicate_test(&mut self, idx: usize) -> Option<usize> {
        let orig = self.tests.get(idx)?.clone();
        let id = self.alloc_id();
        let mut copy = orig;
        copy.id = id;
        copy.name = format!("{} (copy)", copy.name);
        self.tests.insert(idx + 1, copy);
        Some(idx + 1)
    }

    pub fn remove_test(&mut self, idx: usize) {
        if idx < self.tests.len() {
            self.tests.remove(idx);
        }
    }

    /// Generates a suite of tests where each case uses its own independent seed, `ModelConfig`,
    /// and fresh `CoverageTracker`. Aggregated coverage is computed purely as a read-only
    /// display summary and never alters how subsequent cases are generated.
    pub fn generate_suite(
        &mut self,
        specs: &[SuiteCaseSpec],
    ) -> Result<SuiteGenerationSummary, String> {
        let mut generated = Vec::with_capacity(specs.len());
        let mut union_atoms: BTreeSet<String> = BTreeSet::new();
        let mut total_steps = 0usize;
        let mut max_target_atoms = 0usize;

        for (case_idx, spec) in specs.iter().enumerate() {
            let gen_cfg = GeneratorConfig {
                seed: spec.seed,
                steps: spec.steps,
                strategy: spec.strategy,
                weights: spec.weights,
                campaign_base_seed: None,
                case_index: Some(case_idx),
            };
            // Independent per-case generation guarantees case N never depends on case N-1.
            let (trace, report): (TraceArtifact, CoverageReport) =
                Generator::generate_trace(&spec.config, &gen_cfg)
                    .map_err(|e| format!("case `{}` generation failed: {e}", spec.name))?;

            for atom in &report.planned_atoms {
                union_atoms.insert(format!("{atom:?}"));
            }
            max_target_atoms = max_target_atoms
                .max(report.planned_atoms.len() + report.unverified_target_atoms.len());
            total_steps += trace.actions.len();
            generated.push((spec.name.clone(), trace));
        }

        for (name, trace) in generated {
            self.add_from_trace(name, &trace);
        }

        let summary = SuiteGenerationSummary {
            generated_count: specs.len(),
            total_steps,
            unique_atoms_covered: union_atoms.len(),
            target_atoms: max_target_atoms,
        };
        self.last_suite_summary = Some(summary.clone());
        Ok(summary)
    }

    /// Convenience helper building `count` independent `SuiteCaseSpec`s from a base seed.
    pub fn build_independent_specs(
        base_seed: u64,
        count: usize,
        steps_per_test: usize,
        strategy: ExplorationStrategy,
        weights: ScenarioWeights,
        config: &ModelConfig,
    ) -> Vec<SuiteCaseSpec> {
        (0..count)
            .map(|i| {
                let seed = derive_case_seed(base_seed, i);
                SuiteCaseSpec {
                    name: format!("Generated #{} (seed {seed})", i + 1),
                    config: config.clone(),
                    seed,
                    steps: steps_per_test,
                    strategy,
                    weights,
                }
            })
            .collect()
    }
}

fn compute_predicted_outcomes(actions: &[MultipassAction]) -> Vec<ExpectedOutcome> {
    let mut state = MultipassState::new();
    let mut out = Vec::with_capacity(actions.len());
    for action in actions {
        let pred = predict(&state, action);
        out.push(pred.outcome);
        state = pred.next_state;
    }
    out
}

fn build_schema_suggestions(state: &MultipassState, config: &ModelConfig) -> Vec<SchemaSuggestion> {
    let schemas: Vec<ActionSchema> = action_schemas(state, config);
    let mut suggestions = Vec::with_capacity(schemas.len());
    for schema in schemas {
        let probe = instantiate_probe(&schema, state, config);
        let pred = predict(state, &probe);
        let cli_command = format!(
            "multipass {}",
            probe.to_cli_args(&config.pinned_image).join(" ")
        );
        suggestions.push(SchemaSuggestion {
            family: schema.family(),
            class: schema.scenario_class(),
            schema,
            probe_action: probe,
            cli_command,
            predicted_outcome: pred.outcome,
        });
    }
    suggestions
}
