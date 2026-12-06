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

use multipass_pbt::adapter::{
    ActualOutcome, CommandReceipt, SimulatedAdapter, SimulatorFault, StabilizationPoll,
};
use multipass_pbt::model::{
    BootIdentityReason, CommandFamily, ExpectedOutcome, Mismatch, MismatchKind, ModelConfig,
    MultipassAction, MultipassState, RawObservation, RejectionKind, TargetSelector, predict,
};
use multipass_pbt::runner::{CleanupPolicy, RunnerOptions, TestRunner};
use multipass_pbt::trace::{
    ExecutedStepTrace, FailureSignature, PhaseAdapterError, TraceArtifact, TraceStatus,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepVerdict {
    Passed,
    Failed,
    InfraError,
    NotExecuted,
}

impl StepVerdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Passed => "PASS",
            Self::Failed => "FAIL",
            Self::InfraError => "INFRA ERROR",
            Self::NotExecuted => "NOT EXECUTED",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcomeView {
    Succeeded,
    UnexpectedSuccess {
        expected_rejection: RejectionKind,
    },
    ExpectedRejection(RejectionKind),
    UnexpectedRejection {
        actual: RejectionKind,
        expected: ExpectedOutcome,
    },
    UnclassifiedFailure {
        exit_code: Option<i32>,
    },
    InfraError(PhaseAdapterError),
    NotExecuted,
}

impl CommandOutcomeView {
    pub fn short_label(&self) -> String {
        match self {
            Self::Succeeded => "Succeeded".to_string(),
            Self::UnexpectedSuccess { expected_rejection } => {
                format!("Succeeded (expected {expected_rejection})")
            }
            Self::ExpectedRejection(kind) => format!("Rejected ({kind}) — expected"),
            Self::UnexpectedRejection { actual, .. } => format!("Rejected ({actual}) — unexpected"),
            Self::UnclassifiedFailure { exit_code } => match exit_code {
                Some(code) => format!("Exit {code} (unclassified)"),
                None => "Failed (unclassified)".to_string(),
            },
            Self::InfraError(err) => format!("Infra error ({})", err.phase),
            Self::NotExecuted => "Not executed".to_string(),
        }
    }

    pub fn is_expected_rejection(&self) -> bool {
        matches!(self, Self::ExpectedRejection(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingDisplay {
    Recorded(u64),
    NotRecorded,
}

impl TimingDisplay {
    pub fn format_human(self) -> String {
        match self {
            Self::Recorded(ms) if ms >= 1_000 => format!("{:.2} s", ms as f64 / 1_000.0),
            Self::Recorded(ms) => format!("{ms} ms"),
            Self::NotRecorded => "not recorded".to_string(),
        }
    }
}

impl fmt::Display for TimingDisplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_human())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservedStateView {
    Present(RawObservation),
    NoObservation { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MismatchExplanation {
    pub kind: MismatchKind,
    pub headline: String,
    pub inferred_cause: Option<String>,
    pub sources: Vec<String>,
    pub expected_raw: String,
    pub observed_raw: String,
}

#[derive(Debug, Clone)]
pub struct StepDiagnostic {
    pub index: usize,
    pub action: MultipassAction,
    pub cli_command: String,
    pub expected_outcome: ExpectedOutcome,
    pub expected_state: MultipassState,
    pub verdict: StepVerdict,
    pub command_outcome: CommandOutcomeView,
    pub command_time: TimingDisplay,
    pub total_step_time: TimingDisplay,
    pub observation_time: TimingDisplay,
    pub receipt: Option<CommandReceipt>,
    pub observed: ObservedStateView,
    pub stabilization_polls: Vec<StabilizationPoll>,
    pub mismatches: Vec<Mismatch>,
    pub explanations: Vec<MismatchExplanation>,
    pub adapter_error: Option<PhaseAdapterError>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurationSummary {
    pub count: usize,
    pub min_ms: u64,
    pub avg_ms: u64,
    pub max_ms: u64,
    pub total_ms: u64,
}

impl DurationSummary {
    fn from_samples(samples: &[u64]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let mut min_ms = u64::MAX;
        let mut max_ms = 0u64;
        let mut total_ms = 0u64;
        for &v in samples {
            min_ms = min_ms.min(v);
            max_ms = max_ms.max(v);
            total_ms = total_ms.saturating_add(v);
        }
        let count = samples.len();
        let avg_ms = total_ms / (count as u64);
        Some(Self {
            count,
            min_ms,
            avg_ms,
            max_ms,
            total_ms,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandTimingRow {
    pub family: CommandFamily,
    pub executions: usize,
    pub passed: usize,
    pub expected_rejections: usize,
    pub failed: usize,
    pub infra_errors: usize,
    pub command_timing: Option<DurationSummary>,
    pub total_step_timing: Option<DurationSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandTimingTable {
    pub rows: Vec<CommandTimingRow>,
    pub total_executed_commands: usize,
    pub total_passed_steps: usize,
    pub total_expected_rejections: usize,
    pub total_failed_steps: usize,
    pub total_infra_errors: usize,
    pub command_time_sum_ms: Option<u64>,
    pub total_step_time_sum_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct TraceDocument {
    pub label: String,
    pub source_path: Option<String>,
    pub trace: Arc<TraceArtifact>,
    pub steps: Vec<StepDiagnostic>,
    pub timing_table: CommandTimingTable,
}

impl TraceDocument {
    pub fn load_from_path(path: &Path) -> anyhow::Result<Self> {
        let trace = TraceArtifact::load_validated(path)?;
        let label = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("trace.json")
            .to_string();
        Ok(Self::from_trace(
            Arc::new(trace),
            label,
            Some(path.display().to_string()),
        ))
    }

    pub fn from_trace(
        trace: Arc<TraceArtifact>,
        label: impl Into<String>,
        source_path: Option<String>,
    ) -> Self {
        let steps = build_step_diagnostics(&trace);
        let timing_table = build_timing_table(&steps);
        Self {
            label: label.into(),
            source_path,
            trace,
            steps,
            timing_table,
        }
    }

    pub fn default_selected_step(&self) -> Option<usize> {
        if let Some(fail_idx) = self.trace.failing_step
            && fail_idx < self.steps.len()
        {
            return Some(fail_idx);
        }
        if !self.steps.is_empty() {
            Some(0)
        } else {
            None
        }
    }

    pub fn status(&self) -> TraceStatus {
        self.trace.status
    }

    pub fn failure_signature(&self) -> Option<&FailureSignature> {
        self.trace.failure_signature.as_ref()
    }

    pub fn setup_error(&self) -> Option<&PhaseAdapterError> {
        self.trace.setup_error.as_ref()
    }

    /// Returns `Ok(())` when this trace can be shrunk, or `Err(reason)` explaining why
    /// shrinking is disabled (e.g., 0-step setup failure, passing trace, or empty actions).
    pub fn shrink_eligibility(&self) -> Result<(), String> {
        if let Some(err) = &self.trace.setup_error {
            return Err(format!(
                "Shrinking disabled: 0-step setup failure in phase `{}` ({}).",
                err.phase, err.error
            ));
        }
        if self.trace.actions.is_empty() {
            return Err("Shrinking disabled: trace has zero actions.".to_string());
        }
        if self.trace.failure_signature.is_none() {
            return Err(format!(
                "Shrinking disabled: trace has no recorded failure (status: {}).",
                self.trace.status
            ));
        }
        if self.trace.failing_step.is_none() {
            return Err("Shrinking disabled: failure has no failing step index.".to_string());
        }
        Ok(())
    }
}

/// Generates a real failing `restore-stale-head` v1 `TraceArtifact` using `SimulatedAdapter`.
///
/// The walk launches `vm1`, stops it, takes `s1` and `s2`, restores `vm1.s1 --destructive`,
/// and takes `s3` (plus one trailing unexecuted step `start vm1` to verify stop-on-failure).
pub fn generate_restore_stale_head_fixture() -> TraceArtifact {
    let config = ModelConfig::default();
    let actions = vec![
        MultipassAction::Launch {
            vm: "vm1".to_string(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm1".to_string()]),
            force: false,
        },
        MultipassAction::Snapshot {
            vm: "vm1".to_string(),
            name: Some("s1".to_string()),
            comment: Some("base".to_string()),
            restart: false,
        },
        MultipassAction::Snapshot {
            vm: "vm1".to_string(),
            name: Some("s2".to_string()),
            comment: Some("child".to_string()),
            restart: false,
        },
        MultipassAction::Restore {
            vm: "vm1".to_string(),
            snapshot: "s1".to_string(),
            destructive: true,
        },
        MultipassAction::Snapshot {
            vm: "vm1".to_string(),
            name: Some("s3".to_string()),
            comment: Some("branch".to_string()),
            restart: false,
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm1".to_string()]),
        },
    ];
    let mut sim = SimulatedAdapter::new(Some(SimulatorFault::RestoreLeavesHeadUnchanged));
    TestRunner::run_actions(
        &mut sim,
        &config,
        &actions,
        &RunnerOptions {
            cleanup_policy: CleanupPolicy::Always,
            generation: None,
        },
    )
    .expect("restore-stale-head fixture must execute cleanly")
}

fn build_step_diagnostics(trace: &TraceArtifact) -> Vec<StepDiagnostic> {
    let mut diagnostics = Vec::with_capacity(trace.actions.len());
    let mut prior_restore_vms: BTreeSet<String> = BTreeSet::new();
    let mut predicted_state = MultipassState::new();

    for (index, action) in trace.actions.iter().enumerate() {
        let prediction = predict(&predicted_state, action);
        let cli_args = action.to_cli_args(&trace.config.pinned_image);
        let cli_command = format!("multipass {}", cli_args.join(" "));

        if let Some(exec_step) = trace.steps.get(index) {
            let verdict = classify_verdict(exec_step);
            let command_outcome = classify_command_outcome(exec_step);
            let command_time = exec_step
                .receipt
                .as_ref()
                .map(|r| TimingDisplay::Recorded(r.duration_ms))
                .unwrap_or(TimingDisplay::NotRecorded);
            let total_step_time = exec_step
                .step_duration_ms
                .map(TimingDisplay::Recorded)
                .unwrap_or(TimingDisplay::NotRecorded);
            let observation_time = exec_step
                .observation_duration_ms
                .map(TimingDisplay::Recorded)
                .unwrap_or(TimingDisplay::NotRecorded);

            let observed = match &exec_step.observation {
                Some(raw) => ObservedStateView::Present(raw.clone()),
                None => {
                    let reason = match &exec_step.adapter_error {
                        Some(err) => {
                            format!(
                                "No observation recorded (infrastructure error in {})",
                                err.phase
                            )
                        }
                        None => "No observation recorded for this step".to_string(),
                    };
                    ObservedStateView::NoObservation { reason }
                }
            };

            let explanations = explain_mismatches(&exec_step.mismatches, &prior_restore_vms);

            diagnostics.push(StepDiagnostic {
                index,
                action: action.clone(),
                cli_command,
                expected_outcome: exec_step.expected_outcome,
                expected_state: exec_step.expected_state.clone(),
                verdict,
                command_outcome,
                command_time,
                total_step_time,
                observation_time,
                receipt: exec_step.receipt.clone(),
                observed,
                stabilization_polls: exec_step.stabilization_polls.clone(),
                mismatches: exec_step.mismatches.clone(),
                explanations,
                adapter_error: exec_step.adapter_error.clone(),
            });

            if let MultipassAction::Restore { vm, .. } = action
                && exec_step.passed
                && exec_step.expected_outcome == ExpectedOutcome::Success
            {
                prior_restore_vms.insert(vm.clone());
            }
            predicted_state = exec_step.expected_state.clone();
        } else {
            let reason = match trace.status {
                TraceStatus::Planned => {
                    "No observation recorded (trace is planned only and has not been executed)"
                        .to_string()
                }
                TraceStatus::Failed => match trace.failing_step {
                    Some(fail_idx) => format!(
                        "No observation recorded (step not executed — test stopped on failure at step #{fail_idx})"
                    ),
                    None => "No observation recorded (step not executed — test stopped on failure)"
                        .to_string(),
                },
                TraceStatus::InfrastructureError => {
                    "No observation recorded (step not executed — stopped due to infrastructure error)"
                        .to_string()
                }
                TraceStatus::Passed => {
                    "No observation recorded (step missing from trace execution log)".to_string()
                }
                TraceStatus::Cancelled => {
                    "No observation recorded (step not executed — run was cancelled before this step)"
                        .to_string()
                }
            };

            diagnostics.push(StepDiagnostic {
                index,
                action: action.clone(),
                cli_command,
                expected_outcome: prediction.outcome,
                expected_state: prediction.next_state.clone(),
                verdict: StepVerdict::NotExecuted,
                command_outcome: CommandOutcomeView::NotExecuted,
                command_time: TimingDisplay::NotRecorded,
                total_step_time: TimingDisplay::NotRecorded,
                observation_time: TimingDisplay::NotRecorded,
                receipt: None,
                observed: ObservedStateView::NoObservation { reason },
                stabilization_polls: Vec::new(),
                mismatches: Vec::new(),
                explanations: Vec::new(),
                adapter_error: None,
            });
            predicted_state = prediction.next_state;
        }
    }

    diagnostics
}

fn classify_verdict(step: &ExecutedStepTrace) -> StepVerdict {
    if step.adapter_error.is_some() {
        StepVerdict::InfraError
    } else if step.passed {
        StepVerdict::Passed
    } else {
        StepVerdict::Failed
    }
}

fn classify_command_outcome(step: &ExecutedStepTrace) -> CommandOutcomeView {
    if let Some(err) = &step.adapter_error {
        return CommandOutcomeView::InfraError(err.clone());
    }
    let Some(receipt) = &step.receipt else {
        return CommandOutcomeView::NotExecuted;
    };
    match (&receipt.outcome, step.expected_outcome) {
        (ActualOutcome::Success, ExpectedOutcome::Success) => CommandOutcomeView::Succeeded,
        (ActualOutcome::Success, ExpectedOutcome::Rejected(expected_rejection)) => {
            CommandOutcomeView::UnexpectedSuccess { expected_rejection }
        }
        (ActualOutcome::Rejected(actual), ExpectedOutcome::Rejected(expected))
            if *actual == expected =>
        {
            CommandOutcomeView::ExpectedRejection(*actual)
        }
        (ActualOutcome::Rejected(actual), expected) => CommandOutcomeView::UnexpectedRejection {
            actual: *actual,
            expected,
        },
        (ActualOutcome::UnclassifiedFailure { exit_code, .. }, _) => {
            CommandOutcomeView::UnclassifiedFailure {
                exit_code: Some(*exit_code),
            }
        }
    }
}

fn build_timing_table(steps: &[StepDiagnostic]) -> CommandTimingTable {
    struct Acc {
        executions: usize,
        passed: usize,
        expected_rejections: usize,
        failed: usize,
        infra_errors: usize,
        cmd_samples: Vec<u64>,
        total_samples: Vec<u64>,
    }

    let mut by_family: BTreeMap<CommandFamily, Acc> = BTreeMap::new();
    let mut total_executed_commands = 0usize;
    let mut total_passed_steps = 0usize;
    let mut total_expected_rejections = 0usize;
    let mut total_failed_steps = 0usize;
    let mut total_infra_errors = 0usize;
    let mut cmd_sum = 0u64;
    let mut any_cmd_time = false;
    let mut total_sum = 0u64;
    let mut any_total_time = false;

    for step in steps {
        if step.verdict == StepVerdict::NotExecuted {
            continue;
        }
        total_executed_commands += 1;
        let entry = by_family
            .entry(step.action.family())
            .or_insert_with(|| Acc {
                executions: 0,
                passed: 0,
                expected_rejections: 0,
                failed: 0,
                infra_errors: 0,
                cmd_samples: Vec::new(),
                total_samples: Vec::new(),
            });
        entry.executions += 1;
        match step.verdict {
            StepVerdict::Passed => {
                entry.passed += 1;
                total_passed_steps += 1;
            }
            StepVerdict::Failed => {
                entry.failed += 1;
                total_failed_steps += 1;
            }
            StepVerdict::InfraError => {
                entry.infra_errors += 1;
                total_infra_errors += 1;
            }
            StepVerdict::NotExecuted => {}
        }
        if step.command_outcome.is_expected_rejection() {
            entry.expected_rejections += 1;
            total_expected_rejections += 1;
        }
        if let TimingDisplay::Recorded(ms) = step.command_time {
            entry.cmd_samples.push(ms);
            cmd_sum = cmd_sum.saturating_add(ms);
            any_cmd_time = true;
        }
        if let TimingDisplay::Recorded(ms) = step.total_step_time {
            entry.total_samples.push(ms);
            total_sum = total_sum.saturating_add(ms);
            any_total_time = true;
        }
    }

    let rows = by_family
        .into_iter()
        .map(|(family, acc)| CommandTimingRow {
            family,
            executions: acc.executions,
            passed: acc.passed,
            expected_rejections: acc.expected_rejections,
            failed: acc.failed,
            infra_errors: acc.infra_errors,
            command_timing: DurationSummary::from_samples(&acc.cmd_samples),
            total_step_timing: DurationSummary::from_samples(&acc.total_samples),
        })
        .collect();

    CommandTimingTable {
        rows,
        total_executed_commands,
        total_passed_steps,
        total_expected_rejections,
        total_failed_steps,
        total_infra_errors,
        command_time_sum_ms: any_cmd_time.then_some(cmd_sum),
        total_step_time_sum_ms: any_total_time.then_some(total_sum),
    }
}

fn unquote_debug(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        if inner.is_empty() {
            "(none)".to_string()
        } else {
            inner.to_string()
        }
    } else if trimmed.is_empty() {
        "(none)".to_string()
    } else {
        trimmed.to_string()
    }
}

fn parse_snapshot_subject(subject: &str) -> Option<(&str, &str, &str)> {
    // Matches `snapshots[vm.snap].field` or `info_snapshots[vm.snap].field`.
    let open = subject.find('[')?;
    let close = subject.find("].")?;
    let inside = &subject[open + 1..close];
    let field = &subject[close + 2..];
    let (vm, snap) = inside.split_once('.')?;
    Some((vm, snap, field))
}

fn explain_mismatches(
    mismatches: &[Mismatch],
    prior_restore_vms: &BTreeSet<String>,
) -> Vec<MismatchExplanation> {
    let mut explanations: Vec<MismatchExplanation> = Vec::new();
    let mut dedup_index: BTreeMap<(MismatchKind, String, String, String), usize> = BTreeMap::new();

    for m in mismatches {
        if m.kind == MismatchKind::SnapshotMetadata
            && let Some((vm, snap, field)) = parse_snapshot_subject(&m.subject)
        {
            let exp = unquote_debug(&m.expected);
            let act = unquote_debug(&m.actual);
            let key = (
                m.kind,
                format!("{vm}.{snap}.{field}"),
                exp.clone(),
                act.clone(),
            );
            if let Some(&idx) = dedup_index.get(&key) {
                explanations[idx].sources.push(m.subject.clone());
                continue;
            }
            let (headline, inferred_cause) = if field == "parent" {
                let headline = format!(
                    "Snapshot `{snap}` on `{vm}`: expected parent `{exp}`, observed `{act}`."
                );
                let inferred = if prior_restore_vms.contains(vm) {
                    Some(format!(
                        "Inferred cause: `{vm}` was restored earlier in this trace, so its active snapshot head may have stayed on `{act}` instead of moving to `{exp}` (head is not directly reported in Multipass JSON)."
                    ))
                } else {
                    None
                };
                (headline, inferred)
            } else {
                (
                    format!(
                        "Snapshot `{snap}` on `{vm}` ({field}): expected `{exp}`, observed `{act}`."
                    ),
                    None,
                )
            };
            let idx = explanations.len();
            explanations.push(MismatchExplanation {
                kind: m.kind,
                headline,
                inferred_cause,
                sources: vec![m.subject.clone()],
                expected_raw: m.expected.clone(),
                observed_raw: m.actual.clone(),
            });
            dedup_index.insert(key, idx);
            continue;
        }

        let headline = match m.kind {
            MismatchKind::SnapshotChildrenTree => {
                if let Some((vm, snap, _)) = parse_snapshot_subject(&m.subject) {
                    format!(
                        "Snapshot `{snap}` on `{vm}` children mismatch: expected {}, observed {}.",
                        m.expected, m.actual
                    )
                } else {
                    format!(
                        "Snapshot children mismatch on {}: expected {}, observed {}.",
                        m.subject, m.expected, m.actual
                    )
                }
            }
            MismatchKind::LifecycleState => format!(
                "Lifecycle state mismatch on `{}`: expected {}, observed {}.",
                m.subject, m.expected, m.actual
            ),
            MismatchKind::BootIdentity(reason) => {
                let detail = match reason {
                    BootIdentityReason::MissingOrEmpty => "running VM returned no kernel boot_id",
                    BootIdentityReason::ChangedWithinSameEra => {
                        "boot_id changed when VM should have resumed in the same boot era"
                    }
                    BootIdentityReason::ReusedAcrossEras => {
                        "boot_id stayed identical when VM should have booted a fresh kernel"
                    }
                };
                format!("Boot identity violation on `{}`: {detail}.", m.subject)
            }
            MismatchKind::FormattedResource => format!(
                "Resource setting mismatch on `{}`: expected {}, observed {}.",
                m.subject, m.expected, m.actual
            ),
            MismatchKind::DeletedInstanceStillPresent => format!(
                "Deleted instance `{}` is still present: expected {}, observed {}.",
                m.subject, m.expected, m.actual
            ),
            MismatchKind::MissingInstance => format!(
                "Expected instance `{}` was missing from observation.",
                m.subject
            ),
            MismatchKind::UnexpectedInstance => format!(
                "Unexpected instance `{}` appeared in observation.",
                m.subject
            ),
            _ => format!(
                "{} on `{}`: expected {}, observed {}.",
                m.kind, m.subject, m.expected, m.actual
            ),
        };

        explanations.push(MismatchExplanation {
            kind: m.kind,
            headline,
            inferred_cause: None,
            sources: vec![m.subject.clone()],
            expected_raw: m.expected.clone(),
            observed_raw: m.actual.clone(),
        });
    }

    explanations
}
