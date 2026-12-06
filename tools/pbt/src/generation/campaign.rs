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

use crate::adapter::MultipassAdapter;
use crate::generation::coverage::{CoverageReport, ExecutedCampaignTracker};
use crate::generation::generator::{
    ExplorationStrategy, Generator, GeneratorConfig, GeneratorError,
};
use crate::model::ModelConfig;
use crate::runner::{CleanupPolicy, RunnerOptions, TestRunner};
use crate::trace::{FailureSignature, ScenarioWeights, TraceArtifact, TraceStatus};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct CampaignConfig {
    pub base_seed: u64,
    pub cases: usize,
    pub steps_per_case: usize,
    pub strategy: ExplorationStrategy,
    pub weights: ScenarioWeights,
    pub cleanup_policy: CleanupPolicy,
}

impl Default for CampaignConfig {
    fn default() -> Self {
        Self {
            base_seed: 0,
            cases: 1,
            steps_per_case: 30,
            strategy: ExplorationStrategy::CoverageGuided,
            weights: ScenarioWeights::default(),
            cleanup_policy: CleanupPolicy::Always,
        }
    }
}

impl CampaignConfig {
    pub fn validate_with_model(&self, model_config: &ModelConfig) -> Result<(), GeneratorError> {
        TraceArtifact::validate_config(model_config)?;
        if self.cases == 0 {
            return Err(GeneratorError::ZeroCases);
        }
        if self.steps_per_case == 0 {
            return Err(GeneratorError::ZeroSteps);
        }
        if !self.weights.has_positive_enabled_weight(model_config) {
            return Err(GeneratorError::ZeroEnabledClassWeight);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseBrief {
    pub case_index: usize,
    pub seed: u64,
    pub actions_planned: usize,
    pub steps_attempted: usize,
    pub steps_verified: usize,
    pub status: TraceStatus,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CampaignSummary {
    pub base_seed: u64,
    pub strategy: ExplorationStrategy,
    pub weights: ScenarioWeights,
    pub cases_requested: usize,
    pub cases_executed: usize,
    pub status: TraceStatus,
    pub failing_case_index: Option<usize>,
    pub failing_seed: Option<u64>,
    pub failure_signature: Option<FailureSignature>,
    pub cases: Vec<CaseBrief>,
    pub coverage: CoverageReport,
    pub total_duration_ms: u64,
}

impl CampaignSummary {
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let formatted = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(path, format!("{formatted}\n"))
    }
}

/// Derives a deterministic 64-bit seed for case `case_index` from `base_seed`.
/// Case `0` uses `base_seed` verbatim so `generate --seed S` and `run --seed S --cases 1`
/// produce bit-for-bit identical walks.
pub fn derive_case_seed(base_seed: u64, case_index: usize) -> u64 {
    if case_index == 0 {
        return base_seed;
    }
    let mixed_input =
        base_seed.wrapping_add((case_index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    splitmix64(mixed_input)
}

fn splitmix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub struct CampaignRunner;

impl CampaignRunner {
    /// Executes up to `campaign_config.cases` generated walks against `adapter`, stopping
    /// immediately on the first `Failed` or `InfrastructureError` trace.
    pub fn run<A: MultipassAdapter>(
        adapter: &mut A,
        model_config: &ModelConfig,
        campaign_config: &CampaignConfig,
    ) -> Result<(CampaignSummary, TraceArtifact), GeneratorError> {
        // 1. Validate configuration BEFORE touching the adapter.
        campaign_config.validate_with_model(model_config)?;

        let campaign_start = Instant::now();
        let mut coverage_tracker = ExecutedCampaignTracker::new();
        let mut case_briefs = Vec::with_capacity(campaign_config.cases);
        let mut last_trace: Option<TraceArtifact> = None;

        for case_index in 0..campaign_config.cases {
            let seed = derive_case_seed(campaign_config.base_seed, case_index);
            let gen_cfg = GeneratorConfig {
                seed,
                steps: campaign_config.steps_per_case,
                strategy: campaign_config.strategy,
                weights: campaign_config.weights,
                campaign_base_seed: Some(campaign_config.base_seed),
                case_index: Some(case_index),
            };

            let (planned_trace, _) = Generator::generate_trace(model_config, &gen_cfg)?;
            let executed = TestRunner::run_actions(
                adapter,
                model_config,
                &planned_trace.actions,
                &RunnerOptions {
                    cleanup_policy: campaign_config.cleanup_policy,
                    generation: planned_trace.generation.clone(),
                },
            )?;

            coverage_tracker.record_executed_trace(&executed);

            let steps_verified = executed.steps.iter().filter(|s| s.passed).count();
            case_briefs.push(CaseBrief {
                case_index,
                seed,
                actions_planned: executed.actions.len(),
                steps_attempted: executed.steps.len(),
                steps_verified,
                status: executed.status,
                duration_ms: executed.total_duration_ms,
            });

            if executed.status != TraceStatus::Passed {
                let summary = CampaignSummary {
                    base_seed: campaign_config.base_seed,
                    strategy: campaign_config.strategy,
                    weights: campaign_config.weights,
                    cases_requested: campaign_config.cases,
                    cases_executed: case_briefs.len(),
                    status: executed.status,
                    failing_case_index: Some(case_index),
                    failing_seed: Some(seed),
                    failure_signature: executed.failure_signature.clone(),
                    cases: case_briefs,
                    coverage: coverage_tracker.to_report(),
                    total_duration_ms: campaign_start.elapsed().as_millis() as u64,
                };
                return Ok((summary, executed));
            }

            last_trace = Some(executed);
        }

        let final_trace = last_trace.expect("cases >= 1 validated above");
        let summary = CampaignSummary {
            base_seed: campaign_config.base_seed,
            strategy: campaign_config.strategy,
            weights: campaign_config.weights,
            cases_requested: campaign_config.cases,
            cases_executed: case_briefs.len(),
            status: TraceStatus::Passed,
            failing_case_index: None,
            failing_seed: None,
            failure_signature: None,
            cases: case_briefs,
            coverage: coverage_tracker.to_report(),
            total_duration_ms: campaign_start.elapsed().as_millis() as u64,
        };
        Ok((summary, final_trace))
    }
}
