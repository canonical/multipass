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

use crate::adapter::{
    ActualOutcome, AdapterError, AdapterErrorKind, CommandReceipt, EnvironmentMetadata,
    StabilizationPoll,
};
use crate::model::{
    CommandFamily, ConfigError, ExpectedOutcome, Mismatch, MismatchKind, ModelConfig,
    MultipassAction, MultipassState, RawObservation, RejectionKind, ScenarioClass,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::Path;
use std::str::FromStr;
use thiserror::Error;

pub const TRACE_SCHEMA_VERSION: u32 = 1;
pub const MODEL_VERSION: &str = env!("CARGO_PKG_VERSION");

fn default_schema_version() -> u32 {
    TRACE_SCHEMA_VERSION
}

fn default_model_version() -> String {
    MODEL_VERSION.to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenarioWeights {
    pub valid: u64,
    pub idempotent: u64,
    pub negative: u64,
}

impl Default for ScenarioWeights {
    fn default() -> Self {
        Self {
            valid: 75,
            idempotent: 10,
            negative: 15,
        }
    }
}

impl ScenarioWeights {
    pub fn for_class(&self, class: ScenarioClass) -> u64 {
        match class {
            ScenarioClass::Valid => self.valid,
            ScenarioClass::Idempotent => self.idempotent,
            ScenarioClass::Negative => self.negative,
        }
    }

    pub fn enabled_total(&self, config: &ModelConfig) -> u128 {
        let mut total = u128::from(self.valid);
        if config.include_idempotent {
            total += u128::from(self.idempotent);
        }
        if config.include_negative {
            total += u128::from(self.negative);
        }
        total
    }

    pub fn has_positive_enabled_weight(&self, config: &ModelConfig) -> bool {
        self.enabled_total(config) > 0
    }
}

impl fmt::Display for ScenarioWeights {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{},{}", self.valid, self.idempotent, self.negative)
    }
}

impl FromStr for ScenarioWeights {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = s.trim().split(',').collect();
        if parts.len() != 3 {
            return Err(format!(
                "invalid weights '{s}' (expected 'VALID,IDEMPOTENT,NEGATIVE', e.g. '75,10,15')"
            ));
        }
        let valid = parts[0]
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("invalid valid-class weight '{}'", parts[0]))?;
        let idempotent = parts[1]
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("invalid idempotent-class weight '{}'", parts[1]))?;
        let negative = parts[2]
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("invalid negative-class weight '{}'", parts[2]))?;
        Ok(Self {
            valid,
            idempotent,
            negative,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerationMetadata {
    pub seed: u64,
    pub generator_version: String,
    pub strategy: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_steps: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weights: Option<ScenarioWeights>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub campaign_base_seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case_index: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShrinkProvenance {
    /// Action count of the root (pre-shrink) trace.
    pub root_action_count: usize,
    /// Failing step index of the root (pre-shrink) trace, if recorded.
    pub root_failing_step: Option<usize>,
    /// Generation metadata of the root trace, preserved across repeated shrink invocations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_generation: Option<GenerationMetadata>,
    /// Action count of the immediate input trace passed to this shrink invocation.
    pub parent_action_count: usize,
    /// Action count of the resulting minimized trace.
    pub shrunk_action_count: usize,
    /// Replays executed during this shrink invocation.
    pub invocation_replays_used: usize,
    /// Cumulative replays executed across all shrink invocations in the chain.
    pub total_replays_used: usize,
    /// Number of shrink invocations applied (`1` on first shrink, incremented on re-shrink).
    pub shrink_passes_applied: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TraceStatus {
    #[default]
    Planned,
    Passed,
    Failed,
    InfrastructureError,
    Cancelled,
}

impl fmt::Display for TraceStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ExecutionPhase {
    Preflight,
    InitialReset,
    StepMutation,
    StepObservation,
}

impl fmt::Display for ExecutionPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhaseAdapterError {
    pub phase: ExecutionPhase,
    pub error: AdapterError,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ActualOutcomeSignature {
    Success,
    Rejected(RejectionKind),
    UnclassifiedExit { exit_code: i32 },
}

impl ActualOutcomeSignature {
    pub fn from_actual(actual: &ActualOutcome) -> Self {
        match actual {
            ActualOutcome::Success => Self::Success,
            ActualOutcome::Rejected(kind) => Self::Rejected(*kind),
            ActualOutcome::UnclassifiedFailure { exit_code, .. } => Self::UnclassifiedExit {
                exit_code: *exit_code,
            },
        }
    }
}

impl fmt::Display for ActualOutcomeSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Success => f.write_str("Success"),
            Self::Rejected(kind) => write!(f, "Rejected({kind})"),
            Self::UnclassifiedExit { exit_code } => write!(f, "UnclassifiedExit({exit_code})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FailureKind {
    AdapterInfrastructure {
        phase: ExecutionPhase,
        error_kind: AdapterErrorKind,
    },
    ModelDivergence {
        command_family: CommandFamily,
        expected_outcome: ExpectedOutcome,
        actual_outcome: ActualOutcomeSignature,
        mismatch_kinds: BTreeSet<MismatchKind>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FailureSignature {
    pub kind: FailureKind,
}

impl FailureSignature {
    pub fn from_adapter_error(phase: ExecutionPhase, error: &AdapterError) -> Self {
        Self {
            kind: FailureKind::AdapterInfrastructure {
                phase,
                error_kind: error.kind(),
            },
        }
    }

    pub fn from_divergence(
        command_family: CommandFamily,
        expected_outcome: ExpectedOutcome,
        actual_outcome: &ActualOutcome,
        mismatches: &[Mismatch],
    ) -> Self {
        let mismatch_kinds = mismatches.iter().map(|m| m.kind).collect();
        Self {
            kind: FailureKind::ModelDivergence {
                command_family,
                expected_outcome,
                actual_outcome: ActualOutcomeSignature::from_actual(actual_outcome),
                mismatch_kinds,
            },
        }
    }
}

impl fmt::Display for FailureSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            FailureKind::AdapterInfrastructure { phase, error_kind } => {
                write!(f, "AdapterInfrastructure({phase}, {error_kind})")
            }
            FailureKind::ModelDivergence {
                command_family,
                expected_outcome,
                actual_outcome,
                mismatch_kinds,
            } => {
                write!(
                    f,
                    "ModelDivergence(cmd={command_family:?}, expected={expected_outcome}, actual={actual_outcome}, mismatches={mismatch_kinds:?})"
                )
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutedStepTrace {
    pub index: usize,
    pub action: MultipassAction,
    pub cli_args: Vec<String>,
    pub expected_outcome: ExpectedOutcome,
    pub expected_state: MultipassState,
    pub receipt: Option<CommandReceipt>,
    pub observation: Option<RawObservation>,
    pub stabilization_polls: Vec<StabilizationPoll>,
    pub mismatches: Vec<Mismatch>,
    pub adapter_error: Option<PhaseAdapterError>,
    pub passed: bool,
    /// Duration of `adapter.observe(...)` (including stabilization polls), if recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_duration_ms: Option<u64>,
    /// Full step wall time (command + observation/stabilization + comparison, excluding pacing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupReport {
    pub attempted: bool,
    pub succeeded: bool,
    pub duration_ms: u64,
    pub error: Option<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TraceValidationError {
    #[error("unsupported trace schema_version {found} (supported: {supported})")]
    UnsupportedSchemaVersion { found: u32, supported: u32 },
    #[error("invalid model configuration in trace: {0}")]
    InvalidConfig(#[from] ConfigError),
    #[error("pinned_image in ModelConfig must not be empty")]
    EmptyPinnedImage,
    #[error("trace marked Passed has {steps} executed step(s) for {actions} planned action(s)")]
    IncompletePassedTrace { actions: usize, steps: usize },
}

#[derive(Debug, Error)]
pub enum TraceLoadError {
    #[error("failed to read trace file: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid trace JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Validation(#[from] TraceValidationError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceArtifact {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_model_version")]
    pub model_version: String,
    #[serde(default)]
    pub config: ModelConfig,
    #[serde(default)]
    pub generation: Option<GenerationMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shrunk_from: Option<ShrinkProvenance>,
    #[serde(default)]
    pub environment: Option<EnvironmentMetadata>,
    pub actions: Vec<MultipassAction>,
    #[serde(default)]
    pub status: TraceStatus,
    #[serde(default)]
    pub setup_error: Option<PhaseAdapterError>,
    #[serde(default)]
    pub failing_step: Option<usize>,
    #[serde(default)]
    pub failure_signature: Option<FailureSignature>,
    #[serde(default)]
    pub steps: Vec<ExecutedStepTrace>,
    #[serde(default)]
    pub cleanup: Option<CleanupReport>,
    #[serde(default)]
    pub total_duration_ms: u64,
}

impl TraceArtifact {
    pub fn new_planned(
        config: ModelConfig,
        actions: Vec<MultipassAction>,
        generation: Option<GenerationMetadata>,
    ) -> Result<Self, TraceValidationError> {
        Self::validate_config(&config)?;
        Ok(Self {
            schema_version: TRACE_SCHEMA_VERSION,
            model_version: MODEL_VERSION.to_string(),
            config,
            generation,
            shrunk_from: None,
            environment: None,
            actions,
            status: TraceStatus::Planned,
            setup_error: None,
            failing_step: None,
            failure_signature: None,
            steps: Vec::new(),
            cleanup: None,
            total_duration_ms: 0,
        })
    }

    pub fn validate_config(config: &ModelConfig) -> Result<(), TraceValidationError> {
        config.validate()?;
        if config.pinned_image.trim().is_empty() {
            return Err(TraceValidationError::EmptyPinnedImage);
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), TraceValidationError> {
        if self.schema_version != TRACE_SCHEMA_VERSION {
            return Err(TraceValidationError::UnsupportedSchemaVersion {
                found: self.schema_version,
                supported: TRACE_SCHEMA_VERSION,
            });
        }
        Self::validate_config(&self.config)?;
        if self.status == TraceStatus::Passed && self.steps.len() != self.actions.len() {
            return Err(TraceValidationError::IncompletePassedTrace {
                actions: self.actions.len(),
                steps: self.steps.len(),
            });
        }
        Ok(())
    }

    pub fn from_json_str_validated(raw: &str) -> Result<Self, TraceLoadError> {
        let artifact: Self = serde_json::from_str(raw)?;
        artifact.validate()?;
        Ok(artifact)
    }

    pub fn load_validated(path: &Path) -> Result<Self, TraceLoadError> {
        let raw = fs::read_to_string(path)?;
        Self::from_json_str_validated(&raw)
    }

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
