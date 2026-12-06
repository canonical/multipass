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

pub mod cli;
pub mod live_output;
pub mod simulator;

pub use cli::{CliConfig, MultipassCliAdapter};
pub use live_output::{LIVE_OUTPUT_TAIL_MAX_BYTES, LiveCommandOutput, LiveStreamNormalizer};
pub use simulator::{SimulatedAdapter, SimulatorFault};

use crate::model::{
    ExpectedOutcome, Mismatch, ModelConfig, MultipassAction, MultipassState, RawObservation,
    RejectionKind,
};
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActualOutcome {
    Success,
    Rejected(RejectionKind),
    UnclassifiedFailure { exit_code: i32, stderr: String },
}

impl ActualOutcome {
    pub fn matches_expected(&self, expected: ExpectedOutcome) -> bool {
        match (self, expected) {
            (Self::Success, ExpectedOutcome::Success) => true,
            (Self::Rejected(actual), ExpectedOutcome::Rejected(exp)) => *actual == exp,
            _ => false,
        }
    }
}

impl fmt::Display for ActualOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Success => f.write_str("Success"),
            Self::Rejected(kind) => write!(f, "Rejected({kind})"),
            Self::UnclassifiedFailure { exit_code, stderr } => {
                write!(
                    f,
                    "UnclassifiedFailure(exit={exit_code}, stderr={stderr:?})"
                )
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReceipt {
    pub argv: Vec<String>,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
    pub outcome: ActualOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StabilizationPoll {
    pub target: String,
    pub attempt: usize,
    pub elapsed_ms: u64,
    pub exit_code: Option<i32>,
    pub output_or_error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationBundle {
    pub raw: RawObservation,
    pub stabilization_polls: Vec<StabilizationPoll>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentMetadata {
    pub adapter_kind: String,
    pub multipass_client_version: Option<String>,
    pub multipassd_version: Option<String>,
    pub backend_driver: Option<String>,
    pub pinned_image: String,
    #[serde(default)]
    pub simulator_fault: Option<SimulatorFault>,
    #[serde(default)]
    pub command_timeout_ms: Option<u64>,
    #[serde(default)]
    pub ssh_stabilization_ms: Option<u64>,
    #[serde(default)]
    pub max_output_bytes: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AdapterErrorKind {
    Spawn,
    TimedOut,
    TerminatedBySignal,
    PipeIo,
    OutputLimitExceeded,
    DaemonUnreachable,
    MalformedJson,
    ObservationCommandFailed,
    UnstableBootIdDuringStabilization,
    DirtyAfterReset,
}

impl fmt::Display for AdapterErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdapterError {
    #[error("failed to spawn `{bin}`: {message}")]
    Spawn { bin: String, message: String },
    #[error("command `{command}` timed out after {timeout_ms} ms")]
    TimedOut { command: String, timeout_ms: u64 },
    #[error("command `{command}` terminated by signal")]
    TerminatedBySignal { command: String },
    #[error("I/O error while reading {stream} from `{command}`: {message}")]
    PipeIo {
        command: String,
        stream: String,
        message: String,
    },
    #[error("output on {stream} from `{command}` exceeded capture limit of {limit_bytes} bytes")]
    OutputLimitExceeded {
        command: String,
        stream: String,
        limit_bytes: usize,
    },
    #[error("daemon unreachable during `{command}`: {stderr}")]
    DaemonUnreachable { command: String, stderr: String },
    #[error("malformed JSON from `{command}`: {details}")]
    MalformedJson { command: String, details: String },
    #[error("unexpected CLI failure during observation `{command}` (exit {exit_code}): {stderr}")]
    ObservationCommandFailed {
        command: String,
        exit_code: i32,
        stderr: String,
    },
    #[error(
        "boot_id changed unexpectedly during SSH stabilization for `{vm}`: `{first}` -> `{second}`"
    )]
    UnstableBootIdDuringStabilization {
        vm: String,
        first: String,
        second: String,
    },
    #[error(
        "daemon did not match empty initial state s0 after reset ({} mismatches)",
        mismatches.len()
    )]
    DirtyAfterReset {
        observation: Box<RawObservation>,
        mismatches: Vec<Mismatch>,
    },
}

impl AdapterError {
    pub fn kind(&self) -> AdapterErrorKind {
        match self {
            Self::Spawn { .. } => AdapterErrorKind::Spawn,
            Self::TimedOut { .. } => AdapterErrorKind::TimedOut,
            Self::TerminatedBySignal { .. } => AdapterErrorKind::TerminatedBySignal,
            Self::PipeIo { .. } => AdapterErrorKind::PipeIo,
            Self::OutputLimitExceeded { .. } => AdapterErrorKind::OutputLimitExceeded,
            Self::DaemonUnreachable { .. } => AdapterErrorKind::DaemonUnreachable,
            Self::MalformedJson { .. } => AdapterErrorKind::MalformedJson,
            Self::ObservationCommandFailed { .. } => AdapterErrorKind::ObservationCommandFailed,
            Self::UnstableBootIdDuringStabilization { .. } => {
                AdapterErrorKind::UnstableBootIdDuringStabilization
            }
            Self::DirtyAfterReset { .. } => AdapterErrorKind::DirtyAfterReset,
        }
    }
}

pub trait MultipassAdapter {
    /// Returns static baseline metadata (adapter kind, pinned image, configured fault or timeouts)
    /// before live preflight runs, ensuring settings are recorded even if `environment_info` fails.
    fn configured_environment(&self, config: &ModelConfig) -> EnvironmentMetadata;

    /// Queries live backend metadata (versions, active driver) and verifies daemon reachability.
    fn environment_info(
        &mut self,
        config: &ModelConfig,
    ) -> Result<EnvironmentMetadata, AdapterError>;

    /// Resets the backend to the empty initial state (`s0`) and verifies empty observation.
    fn reset(&mut self, config: &ModelConfig) -> Result<ObservationBundle, AdapterError>;

    /// Executes a single concrete mutation action AT MOST ONCE (zero retries).
    fn execute(
        &mut self,
        action: &MultipassAction,
        config: &ModelConfig,
    ) -> Result<CommandReceipt, AdapterError>;

    /// Collects the complete `RawObservation` after a step.
    fn observe(
        &mut self,
        expected_state: &MultipassState,
        config: &ModelConfig,
    ) -> Result<ObservationBundle, AdapterError>;
}
