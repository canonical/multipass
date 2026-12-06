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

#![cfg(feature = "egui-ui")]

use multipass_pbt::adapter::{ActualOutcome, CliConfig, CommandReceipt, SimulatedAdapter};
use multipass_pbt::model::{ExpectedOutcome, ModelConfig, MultipassAction, MultipassState};
use multipass_pbt::runner::{CleanupPolicy, RunnerOptions, TestRunner};
use multipass_pbt::trace::{ExecutedStepTrace, TraceArtifact, TraceStatus};
use multipass_pbt_studio::engine::diagnostics::generate_restore_stale_head_fixture;
use multipass_pbt_studio::engine::history::BoundedRunHistory;
use multipass_pbt_studio::engine::worker::{
    ExecutablePlanItem, ExecutionMode, LiveCliConfirmation, OnFailurePolicy, StudioWorker,
    WorkerCommand, WorkerSubmitError,
};
use multipass_pbt_studio::ui::live_confirm::{PendingLiveOperation, PendingLivePayload};
use std::sync::Arc;

#[test]
fn bounded_history_enforces_counts_and_bytes_retains_failures_and_keeps_oversized_failure_saveable()
{
    let config = ModelConfig::default();
    let mut sim = SimulatedAdapter::new(None);
    let pass_trace = Arc::new(
        TestRunner::run_actions(
            &mut sim,
            &config,
            &[MultipassAction::Launch {
                vm: "vm1".into(),
                spec: config.min_valid_spec(),
            }],
            &RunnerOptions::default(),
        )
        .expect("passing trace"),
    );
    let fail_trace = Arc::new(generate_restore_stale_head_fixture());

    // Tight limits: 3 recent runs, 2 retained failures, 8 KiB byte budget.
    let mut history = BoundedRunHistory::with_limits(3, 2, 8 * 1024);

    // Record 1 failure followed by 5 passing runs:
    // - cumulative counters MUST stay exact (6 total, 5 passed, 1 failed),
    // - recent_runs is capped at 3,
    // - the failure is STILL retained in `retained_failures` (passing runs never evict it!).
    history.record_run("failing-test", 1, Arc::clone(&fail_trace));
    for i in 1..=5 {
        history.record_run(format!("pass-{i}"), i, Arc::clone(&pass_trace));
    }

    assert_eq!(history.counters.total_runs, 6);
    assert_eq!(history.counters.passed_runs, 5);
    assert_eq!(history.counters.failed_runs, 1);
    assert_eq!(history.recent_runs.len(), 3);
    assert_eq!(history.retained_failures.len(), 1);
    assert!(history.retained_failures[0].trace.is_some());
    assert!(history.retained_bytes <= history.max_retained_bytes);

    // Oversized failure (exceeding the 8 KiB budget all by itself):
    // - counters increment accurately,
    // - retained_bytes stays within budget,
    // - `active_oversized_failure` holds the full trace so the user can inspect and save it!
    let mut huge_fail = (*fail_trace).clone();
    huge_fail.steps.push(ExecutedStepTrace {
        index: 6,
        action: MultipassAction::Launch {
            vm: "vm-big".into(),
            spec: config.min_valid_spec(),
        },
        cli_args: vec!["launch".into()],
        expected_outcome: ExpectedOutcome::Success,
        expected_state: MultipassState::new(),
        receipt: Some(CommandReceipt {
            argv: vec!["multipass".into(), "launch".into()],
            exit_code: 1,
            stdout: "X".repeat(16 * 1024),
            stderr: String::new(),
            duration_ms: 10,
            outcome: ActualOutcome::UnclassifiedFailure {
                exit_code: 1,
                stderr: String::new(),
            },
        }),
        observation: None,
        stabilization_polls: Vec::new(),
        mismatches: Vec::new(),
        adapter_error: None,
        passed: false,
        observation_duration_ms: None,
        step_duration_ms: Some(10),
    });
    let huge_arc = Arc::new(huge_fail);
    history.record_run("huge-failure", 7, Arc::clone(&huge_arc));

    assert_eq!(history.counters.total_runs, 7);
    assert_eq!(history.counters.failed_runs, 2);
    assert!(history.retained_bytes <= history.max_retained_bytes);
    let oversized = history
        .active_oversized_failure
        .as_ref()
        .expect("oversized failure must remain held for inspection/saving");
    assert!(oversized.trace.is_some());

    // Confirm the oversized failure can be saved cleanly to disk.
    let tmp = std::env::temp_dir().join("pbt_studio_m4_oversized.json");
    oversized
        .trace
        .as_ref()
        .unwrap()
        .save(&tmp)
        .expect("save oversized failure");
    let loaded = TraceArtifact::load_validated(&tmp).expect("reload saved oversized failure");
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(loaded.status, TraceStatus::Failed);
}

#[test]
fn live_cli_confirmation_binds_exact_binary_operation_and_budget_and_rejects_mismatch() {
    let worker = StudioWorker::spawn(Arc::new(|| {}));
    let config = ModelConfig::default();

    // Forged / mismatched confirmation (binary differs from CliConfig) MUST be rejected with 0 spawns.
    let forged =
        LiveCliConfirmation::confirm("/usr/bin/other-multipass", "Execute 1 test", "1 run");
    let res = worker.submit(WorkerCommand::RunPlanInLiveCli {
        tests: vec![ExecutablePlanItem {
            name: "t1".into(),
            config: config.clone(),
            actions: Vec::new(),
            generation: None,
        }],
        mode: ExecutionMode::RunOnce,
        on_failure: OnFailurePolicy::StopSession,
        cli_config: CliConfig {
            multipass_bin: "/nonexistent/multipass".to_string(),
            ..CliConfig::default()
        },
        cleanup_policy: CleanupPolicy::Always,
        confirmation: forged,
    });
    assert_eq!(res, Err(WorkerSubmitError::InvalidConfirmation));
    assert!(!worker.is_busy());

    // PendingLiveOperation produces a matching bound confirmation and preserves the warning text.
    assert_eq!(
        LiveCliConfirmation::DESTRUCTIVE_WARNING,
        "This operation deletes all Multipass instances."
    );
    let pending = PendingLiveOperation {
        cli_config: CliConfig {
            multipass_bin: "/usr/local/bin/multipass".to_string(),
            ..CliConfig::default()
        },
        operation_summary: "Execute 2 planned test(s) (Repeat 3x)".to_string(),
        budget_summary: "6 total test run(s), cleanup=Always".to_string(),
        payload: PendingLivePayload::RunPlan {
            tests: Vec::new(),
            mode: ExecutionMode::RepeatNTimes { count: 3 },
            on_failure: OnFailurePolicy::StopSession,
            cleanup_policy: CleanupPolicy::Always,
        },
    };
    let confirmed_cmd = pending.into_confirmed_command();
    match confirmed_cmd {
        WorkerCommand::RunPlanInLiveCli {
            cli_config,
            confirmation,
            ..
        } => {
            assert!(confirmation.matches(
                &cli_config.multipass_bin,
                "Execute 2 planned test(s) (Repeat 3x)",
                "6 total test run(s), cleanup=Always"
            ));
        }
        other => panic!("expected RunPlanInLiveCli, got {other:?}"),
    }
}
