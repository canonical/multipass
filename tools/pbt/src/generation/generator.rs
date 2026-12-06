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

pub use crate::model::TargetBucket;

use crate::generation::coverage::{CoverageReport, PlannedCoverageTracker, schema_atoms};
use crate::model::{
    ActionSchema, CommandFamily, ModelConfig, MultipassState, NameAllocator, ScenarioClass,
    action_schemas, instantiate, predict,
};
use crate::trace::{GenerationMetadata, ScenarioWeights, TraceArtifact, TraceValidationError};
use rand::{Rng, RngExt, SeedableRng, rngs::StdRng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

pub const GENERATOR_VERSION: &str = "3";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ExplorationStrategy {
    #[default]
    CoverageGuided,
    Balanced,
}

impl ExplorationStrategy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CoverageGuided => "coverage",
            Self::Balanced => "balanced",
        }
    }
}

impl fmt::Display for ExplorationStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ExplorationStrategy {
    type Err = GeneratorError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "coverage" | "coverage-guided" | "CoverageGuided" => Ok(Self::CoverageGuided),
            "balanced" | "Balanced" => Ok(Self::Balanced),
            other => Err(GeneratorError::UnsupportedStrategy {
                found: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratorConfig {
    pub seed: u64,
    pub steps: usize,
    pub strategy: ExplorationStrategy,
    pub weights: ScenarioWeights,
    pub campaign_base_seed: Option<u64>,
    pub case_index: Option<usize>,
}

impl Default for GeneratorConfig {
    fn default() -> Self {
        Self {
            seed: 0,
            steps: 30,
            strategy: ExplorationStrategy::CoverageGuided,
            weights: ScenarioWeights::default(),
            campaign_base_seed: None,
            case_index: None,
        }
    }
}

impl GeneratorConfig {
    pub fn validate_with_model(&self, model_config: &ModelConfig) -> Result<(), GeneratorError> {
        TraceArtifact::validate_config(model_config)?;
        if self.steps == 0 {
            return Err(GeneratorError::ZeroSteps);
        }
        if !self.weights.has_positive_enabled_weight(model_config) {
            return Err(GeneratorError::ZeroEnabledClassWeight);
        }
        Ok(())
    }

    pub fn to_metadata(&self) -> GenerationMetadata {
        GenerationMetadata {
            seed: self.seed,
            generator_version: GENERATOR_VERSION.to_string(),
            strategy: self.strategy.as_str().to_string(),
            requested_steps: Some(self.steps),
            weights: Some(self.weights),
            campaign_base_seed: self.campaign_base_seed,
            case_index: self.case_index,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum GeneratorError {
    #[error(transparent)]
    InvalidModelConfig(#[from] TraceValidationError),
    #[error("steps must be at least 1")]
    ZeroSteps,
    #[error("cases must be at least 1")]
    ZeroCases,
    #[error("scenario weights have zero total weight across enabled model classes")]
    ZeroEnabledClassWeight,
    #[error("unsupported generator_version '{found}' (supported: '{supported}')")]
    UnsupportedGeneratorVersion {
        found: String,
        supported: &'static str,
    },
    #[error("unsupported exploration strategy '{found}' (expected 'coverage' or 'balanced')")]
    UnsupportedStrategy { found: String },
    #[error("trace generation metadata is missing required field `{field}` for regeneration")]
    MissingMetadataField { field: &'static str },
}

pub struct Generator;

impl Generator {
    /// Pure integer novelty weight for `schema` at `state`:
    /// `0` hits -> `16`, `1` hit -> `4`, `2` hits -> `2`, `>= 3` hits -> `1`.
    pub fn schema_novelty_weight(
        schema: &ActionSchema,
        state: &MultipassState,
        config: &ModelConfig,
        tracker: &PlannedCoverageTracker,
    ) -> u64 {
        let atoms = schema_atoms(schema, state, config);
        let min_hits = atoms
            .iter()
            .map(|a| tracker.atom_count(a))
            .min()
            .unwrap_or(0);
        match min_hits {
            0 => 16,
            1 => 4,
            2 => 2,
            _ => 1,
        }
    }

    /// Computes Level-2 `CommandFamily` weights within a chosen `ScenarioClass`, using the
    /// **maximum** (never sum) member novelty weight so combinatorial fan-out does not skew selection.
    pub fn family_weights_for_class(
        schemas_in_class: &[&ActionSchema],
        state: &MultipassState,
        config: &ModelConfig,
        strategy: ExplorationStrategy,
        tracker: &PlannedCoverageTracker,
    ) -> BTreeMap<CommandFamily, u64> {
        let mut out = BTreeMap::new();
        for schema in schemas_in_class {
            let weight = match strategy {
                ExplorationStrategy::Balanced => 1,
                ExplorationStrategy::CoverageGuided => {
                    Self::schema_novelty_weight(schema, state, config, tracker)
                }
            };
            let entry = out.entry(schema.family()).or_insert(1);
            *entry = (*entry).max(weight);
        }
        out
    }

    /// Computes Level-3 `TargetBucket` weights within a chosen `(ScenarioClass, CommandFamily)`,
    /// using the **maximum** member novelty weight.
    pub fn bucket_weights_for_family(
        schemas_in_family: &[&ActionSchema],
        state: &MultipassState,
        config: &ModelConfig,
        strategy: ExplorationStrategy,
        tracker: &PlannedCoverageTracker,
    ) -> BTreeMap<TargetBucket, u64> {
        let mut out = BTreeMap::new();
        for schema in schemas_in_family {
            let weight = match strategy {
                ExplorationStrategy::Balanced => 1,
                ExplorationStrategy::CoverageGuided => {
                    Self::schema_novelty_weight(schema, state, config, tracker)
                }
            };
            let entry = out.entry(classify_target_bucket(schema)).or_insert(1);
            *entry = (*entry).max(weight);
        }
        out
    }

    /// Performs one 4-level hierarchical `ActionSchema` selection (`ScenarioClass` -> `CommandFamily`
    /// -> `TargetBucket` -> `ActionSchema`) using overflow-free `u128` prefix-sum draws.
    pub fn select_schema<'a, R: Rng + ?Sized>(
        schemas: &'a [ActionSchema],
        state: &MultipassState,
        config: &ModelConfig,
        strategy: ExplorationStrategy,
        weights: ScenarioWeights,
        tracker: &PlannedCoverageTracker,
        rng: &mut R,
    ) -> Option<&'a ActionSchema> {
        if schemas.is_empty() {
            return None;
        }

        // Level 1: ScenarioClass
        let mut by_class: BTreeMap<ScenarioClass, Vec<&'a ActionSchema>> = BTreeMap::new();
        for schema in schemas {
            by_class
                .entry(schema.scenario_class())
                .or_default()
                .push(schema);
        }
        let class_keys: Vec<ScenarioClass> = by_class.keys().copied().collect();
        let mut class_weights: Vec<u64> =
            class_keys.iter().map(|&c| weights.for_class(c)).collect();
        if class_weights.iter().all(|&w| w == 0) {
            // Transient fallback when only zero-weighted classes exist at the current state.
            class_weights.fill(1);
        }
        let chosen_class = class_keys[choose_weighted_index(&class_weights, rng)];
        let class_schemas = &by_class[&chosen_class];

        // Level 2: CommandFamily
        let mut by_family: BTreeMap<CommandFamily, Vec<&'a ActionSchema>> = BTreeMap::new();
        for &schema in class_schemas {
            by_family.entry(schema.family()).or_default().push(schema);
        }
        let fam_weight_map =
            Self::family_weights_for_class(class_schemas, state, config, strategy, tracker);
        let fam_keys: Vec<CommandFamily> = by_family.keys().copied().collect();
        let fam_weights: Vec<u64> = fam_keys.iter().map(|k| fam_weight_map[k]).collect();
        let chosen_family = fam_keys[choose_weighted_index(&fam_weights, rng)];
        let family_schemas = &by_family[&chosen_family];

        // Level 3: TargetBucket
        let mut by_bucket: BTreeMap<TargetBucket, Vec<&'a ActionSchema>> = BTreeMap::new();
        for &schema in family_schemas {
            by_bucket
                .entry(classify_target_bucket(schema))
                .or_default()
                .push(schema);
        }
        let bucket_weight_map =
            Self::bucket_weights_for_family(family_schemas, state, config, strategy, tracker);
        let bucket_keys: Vec<TargetBucket> = by_bucket.keys().copied().collect();
        let bucket_weights: Vec<u64> = bucket_keys.iter().map(|k| bucket_weight_map[k]).collect();
        let chosen_bucket = bucket_keys[choose_weighted_index(&bucket_weights, rng)];
        let bucket_schemas = &by_bucket[&chosen_bucket];

        // Level 4: ActionSchema within bucket
        let schema_weights: Vec<u64> = bucket_schemas
            .iter()
            .map(|schema| match strategy {
                ExplorationStrategy::Balanced => 1,
                ExplorationStrategy::CoverageGuided => {
                    Self::schema_novelty_weight(schema, state, config, tracker)
                }
            })
            .collect();
        let chosen_idx = choose_weighted_index(&schema_weights, rng);
        Some(bucket_schemas[chosen_idx])
    }

    /// Generates a deterministic planned `TraceArtifact` and its predicted `CoverageReport`.
    pub fn generate_trace(
        model_config: &ModelConfig,
        gen_config: &GeneratorConfig,
    ) -> Result<(TraceArtifact, CoverageReport), GeneratorError> {
        gen_config.validate_with_model(model_config)?;

        let mut rng = StdRng::seed_from_u64(gen_config.seed);
        let mut state = MultipassState::new();
        let mut alloc = NameAllocator::new();
        let mut tracker = PlannedCoverageTracker::new();
        let mut actions = Vec::with_capacity(gen_config.steps);

        for _ in 0..gen_config.steps {
            let schemas = action_schemas(&state, model_config);
            let Some(chosen_schema) = Self::select_schema(
                &schemas,
                &state,
                model_config,
                gen_config.strategy,
                gen_config.weights,
                &tracker,
                &mut rng,
            ) else {
                break;
            };

            let class = chosen_schema.scenario_class();
            let action = instantiate(chosen_schema, &state, model_config, &mut rng, &mut alloc);
            let pred = predict(&state, &action);

            tracker.record_planned_step(class, &state, &action, pred.outcome, &pred.next_state);
            state = pred.next_state;
            alloc.register_existing_state(&state);
            actions.push(action);
        }

        let artifact = TraceArtifact::new_planned(
            model_config.clone(),
            actions,
            Some(gen_config.to_metadata()),
        )?;
        Ok((artifact, tracker.to_report()))
    }

    /// Regenerates the full planned `TraceArtifact` from a saved `GenerationMetadata` record,
    /// requiring explicit `generator_version == "1"`, recognized `strategy`, `requested_steps`,
    /// and `weights` rather than guessing missing settings.
    pub fn regenerate_trace(
        model_config: &ModelConfig,
        metadata: &GenerationMetadata,
    ) -> Result<(TraceArtifact, CoverageReport), GeneratorError> {
        if metadata.generator_version != GENERATOR_VERSION {
            return Err(GeneratorError::UnsupportedGeneratorVersion {
                found: metadata.generator_version.clone(),
                supported: GENERATOR_VERSION,
            });
        }
        let strategy = ExplorationStrategy::from_str(&metadata.strategy)?;
        let steps = metadata
            .requested_steps
            .ok_or(GeneratorError::MissingMetadataField {
                field: "requested_steps",
            })?;
        let weights = metadata
            .weights
            .ok_or(GeneratorError::MissingMetadataField { field: "weights" })?;

        let gen_config = GeneratorConfig {
            seed: metadata.seed,
            steps,
            strategy,
            weights,
            campaign_base_seed: metadata.campaign_base_seed,
            case_index: metadata.case_index,
        };
        Self::generate_trace(model_config, &gen_config)
    }
}

/// Preserved backward-compatible wrapper delegating to `ActionSchema::target_bucket`.
pub fn classify_target_bucket(schema: &ActionSchema) -> TargetBucket {
    schema.target_bucket()
}

/// Overflow-free weighted index selection summing `u64` weights in `u128`.
fn choose_weighted_index<R: Rng + ?Sized>(weights: &[u64], rng: &mut R) -> usize {
    let total: u128 = weights.iter().map(|&w| u128::from(w)).sum();
    debug_assert!(total > 0, "choose_weighted_index requires total > 0");
    let draw: u128 = rng.random_range(0..total);
    let mut acc: u128 = 0;
    for (idx, &w) in weights.iter().enumerate() {
        acc += u128::from(w);
        if draw < acc {
            return idx;
        }
    }
    weights.len() - 1
}
