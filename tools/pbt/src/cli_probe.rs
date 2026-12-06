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

pub use crate::adapter::cli::{
    CliConfig as CliProbeConfig, MultipassCliAdapter, classify_command_output,
    parse_detailed_snapshots_json, parse_info_json, parse_list_json, parse_snapshots_json,
    parse_version_json,
};
pub use crate::adapter::{
    ActualOutcome, AdapterError as ProbeError, CommandReceipt, MultipassAdapter, StabilizationPoll,
};

use crate::model::{
    BootIdentityChecker, ExpectedOutcome, Mismatch, ModelConfig, MultipassAction, MultipassState,
    NameAllocator, RawObservation, compare_observation, predict,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRecord {
    pub index: usize,
    pub action: MultipassAction,
    pub expected_outcome: ExpectedOutcome,
    pub receipt: CommandReceipt,
    pub stabilization_polls: Vec<StabilizationPoll>,
}

/// Persistent session state for driving the Rust model one step at a time from the shell.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepSession {
    pub config: ModelConfig,
    pub state: MultipassState,
    pub boot_checker: BootIdentityChecker,
    pub name_allocator: NameAllocator,
    pub history: Vec<StepRecord>,
}

impl StepSession {
    pub fn new(config: ModelConfig) -> Self {
        Self {
            config,
            state: MultipassState::new(),
            boot_checker: BootIdentityChecker::new(),
            name_allocator: NameAllocator::new(),
            history: Vec::new(),
        }
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let raw = fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let formatted = serde_json::to_string_pretty(self)?;
        fs::write(path, format!("{formatted}\n"))?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepApplyReport {
    pub passed: bool,
    pub action: MultipassAction,
    pub cli_command: String,
    pub expected_outcome: ExpectedOutcome,
    pub actual_outcome: ActualOutcome,
    pub receipt: CommandReceipt,
    pub stabilization_polls: Vec<StabilizationPoll>,
    pub raw_observation: RawObservation,
    pub mismatches: Vec<Mismatch>,
    pub resulting_state: MultipassState,
}

/// Executes a single `multipass` command with `stdin = Stdio::null()` and bounded timeout/output.
pub fn run_multipass_once(
    probe: &CliProbeConfig,
    args: &[String],
) -> Result<CommandReceipt, ProbeError> {
    MultipassCliAdapter::new(probe.clone()).run_once(args)
}

/// Wipes all instances (`multipass delete --all --force`) and returns any mismatches against `s0`.
pub fn reset_daemon_all(
    probe: &CliProbeConfig,
    model_config: &ModelConfig,
) -> Result<(RawObservation, Vec<Mismatch>), ProbeError> {
    let mut adapter = MultipassCliAdapter::new(probe.clone());
    let (bundle, mismatches) = adapter.wipe_and_observe(model_config)?;
    Ok((bundle.raw, mismatches))
}

/// Executes one concrete `MultipassAction`, observes the full daemon state, checks all
/// model predictions, and commits `next_state` to `session` iff all checks pass.
pub fn execute_and_verify_step(
    probe: &CliProbeConfig,
    session: &mut StepSession,
    action: MultipassAction,
) -> Result<StepApplyReport, ProbeError> {
    session
        .name_allocator
        .register_existing_state(&session.state);
    let prediction = predict(&session.state, &action);
    let args = action.to_cli_args(&session.config.pinned_image);
    let cli_command = format!("{} {}", probe.multipass_bin, args.join(" "));

    let mut adapter = MultipassCliAdapter::new(probe.clone());
    let receipt = adapter.execute(&action, &session.config)?;
    let outcome_ok = receipt.outcome.matches_expected(prediction.outcome);

    let obs_bundle = adapter.observe(&prediction.next_state, &session.config)?;

    let mut candidate_checker = session.boot_checker.clone();
    let mismatches = compare_observation(
        &prediction.next_state,
        &session.config,
        &obs_bundle.raw,
        &mut candidate_checker,
    );

    let passed = outcome_ok && mismatches.is_empty();
    let actual_outcome = receipt.outcome.clone();

    if passed {
        let next_idx = session.history.len();
        session.history.push(StepRecord {
            index: next_idx,
            action: action.clone(),
            expected_outcome: prediction.outcome,
            receipt: receipt.clone(),
            stabilization_polls: obs_bundle.stabilization_polls.clone(),
        });
        session.state = prediction.next_state.clone();
        session.boot_checker = candidate_checker;
        session
            .name_allocator
            .register_existing_state(&session.state);
    }

    Ok(StepApplyReport {
        passed,
        action,
        cli_command,
        expected_outcome: prediction.outcome,
        actual_outcome,
        receipt,
        stabilization_polls: obs_bundle.stabilization_polls,
        raw_observation: obs_bundle.raw,
        mismatches,
        resulting_state: prediction.next_state,
    })
}

/// Runs the read-only CLI observation suite against the live daemon.
pub fn collect_observation(
    probe: &CliProbeConfig,
    expected_state: &MultipassState,
    config: &ModelConfig,
) -> Result<(RawObservation, Vec<StabilizationPoll>), ProbeError> {
    let mut adapter = MultipassCliAdapter::new(probe.clone());
    let bundle = adapter.observe(expected_state, config)?;
    Ok((bundle.raw, bundle.stabilization_polls))
}
