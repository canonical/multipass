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

use multipass_pbt::adapter::cli::{
    DrainOutcome, MAX_DRAIN_BYTES_PER_PASS, collect_stream_bounded, drain_nonblocking_stream,
};
use multipass_pbt::adapter::{
    AdapterError, AdapterErrorKind, CommandReceipt, EnvironmentMetadata, MultipassAdapter,
    ObservationBundle, SimulatedAdapter, SimulatorFault,
};
use multipass_pbt::model::{
    BootIdentityReason, CommandFamily, ExpectedOutcome, Mismatch, MismatchKind, ModelConfig,
    MultipassAction, MultipassState, RawObservation, RejectionKind, ResourceSpec,
};
use multipass_pbt::runner::{CleanupPolicy, RunnerOptions, TestRunner};
use multipass_pbt::trace::{
    ActualOutcomeSignature, ExecutionPhase, FailureKind, FailureSignature, TraceArtifact,
    TraceLoadError, TraceStatus, TraceValidationError,
};
use std::collections::BTreeSet;
use std::io::{self, Read};

fn spec() -> ResourceSpec {
    ResourceSpec {
        cpus: 2,
        memory_mib: 1024,
        disk_mib: 5120,
    }
}

fn parse_seq(cmds: &[&str]) -> Vec<MultipassAction> {
    let default_spec = spec();
    cmds.iter()
        .map(|s| MultipassAction::parse_flexible(s, &default_spec).expect("valid shorthand"))
        .collect()
}

#[test]
fn clean_simulator_walk_verifies_lifecycle_snapshots_batches_and_cleanup() {
    let config = ModelConfig::default();
    let actions = parse_seq(&[
        "launch pbt-vm1 --cpus 2 --memory 1280M --disk 6144M",
        "start pbt-vm1",
        "suspend pbt-vm1",
        "stop pbt-vm1",
        "start pbt-vm1",
        "stop pbt-vm1",
        "suspend pbt-vm1",
        "start pbt-vm1",
        "snapshot pbt-vm1 --restart --comment 'root'",
        "snapshot pbt-vm1 --restart --name snapshot1",
        "stop pbt-vm1",
        "snapshot pbt-vm1 --name mid",
        "snapshot pbt-vm1 --name leaf",
        "delete --force pbt-vm1.mid",
        "launch pbt-vm2 --cpus 1 --memory 1024M --disk 5120M",
        "stop pbt-vm1 pbt-missing",
        "stop --all",
        "start --all",
        "stop --force --all",
        "delete --force pbt-vm1",
        "start pbt-vm1",
        "delete --force --all",
    ]);

    let mut sim = SimulatedAdapter::new(None);
    let trace = TestRunner::run_actions(&mut sim, &config, &actions, &RunnerOptions::default())
        .expect("valid config");

    assert_eq!(trace.status, TraceStatus::Passed);
    assert_eq!(trace.steps.len(), actions.len());
    assert!(trace.failure_signature.is_none());
    assert!(trace.setup_error.is_none());
    let cleanup = trace.cleanup.expect("cleanup recorded");
    assert!(cleanup.attempted);
    assert!(cleanup.succeeded);
}

#[test]
fn minimal_actions_only_json_loads_as_planned_and_replays_cleanly() {
    let raw_json = r#"{
        "actions": [
            {
                "Launch": {
                    "vm": "pbt-vm1",
                    "spec": { "cpus": 2, "memory_mib": 1024, "disk_mib": 5120 }
                }
            },
            {
                "Stop": {
                    "targets": { "Names": ["pbt-vm1"] },
                    "force": false
                }
            },
            {
                "DeleteInstances": {
                    "targets": { "Names": ["pbt-vm1"] },
                    "force": true
                }
            }
        ]
    }"#;

    let planned =
        TraceArtifact::from_json_str_validated(raw_json).expect("minimal JSON should validate");
    assert_eq!(planned.schema_version, 1);
    assert_eq!(planned.status, TraceStatus::Planned);
    assert_eq!(planned.actions.len(), 3);

    let mut sim = SimulatedAdapter::new(None);
    let executed = TestRunner::run_actions(
        &mut sim,
        &planned.config,
        &planned.actions,
        &RunnerOptions::default(),
    )
    .expect("valid config");
    assert_eq!(executed.status, TraceStatus::Passed);
    assert_eq!(executed.steps.len(), 3);
}

#[test]
fn all_nine_simulator_faults_produce_exact_expected_and_pairwise_distinct_signatures() {
    let config = ModelConfig::default();

    let cases: Vec<(SimulatorFault, Vec<MultipassAction>, FailureSignature)> = vec![
        (
            SimulatorFault::SilentForceStopFailureOnRunning,
            parse_seq(&[
                "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
                "stop --force pbt-vm1",
            ]),
            FailureSignature {
                kind: FailureKind::ModelDivergence {
                    command_family: CommandFamily::Stop,
                    expected_outcome: ExpectedOutcome::Success,
                    actual_outcome: ActualOutcomeSignature::UnclassifiedExit { exit_code: 2 },
                    mismatch_kinds: BTreeSet::from([
                        MismatchKind::LifecycleState,
                        MismatchKind::Ipv4Liveness,
                        MismatchKind::InfoRuntimeField,
                    ]),
                },
            },
        ),
        (
            SimulatorFault::ResumeRotatesBootId,
            parse_seq(&[
                "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
                "suspend pbt-vm1",
                "start pbt-vm1",
            ]),
            FailureSignature {
                kind: FailureKind::ModelDivergence {
                    command_family: CommandFamily::Start,
                    expected_outcome: ExpectedOutcome::Success,
                    actual_outcome: ActualOutcomeSignature::Success,
                    mismatch_kinds: BTreeSet::from([MismatchKind::BootIdentity(
                        BootIdentityReason::ChangedWithinSameEra,
                    )]),
                },
            },
        ),
        (
            SimulatorFault::ColdStartReusesBootId,
            parse_seq(&[
                "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
                "stop pbt-vm1",
                "start pbt-vm1",
            ]),
            FailureSignature {
                kind: FailureKind::ModelDivergence {
                    command_family: CommandFamily::Start,
                    expected_outcome: ExpectedOutcome::Success,
                    actual_outcome: ActualOutcomeSignature::Success,
                    mismatch_kinds: BTreeSet::from([MismatchKind::BootIdentity(
                        BootIdentityReason::ReusedAcrossEras,
                    )]),
                },
            },
        ),
        (
            SimulatorFault::BrokenSnapshotReparenting,
            parse_seq(&[
                "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
                "stop pbt-vm1",
                "snapshot pbt-vm1 --name root",
                "snapshot pbt-vm1 --name mid",
                "snapshot pbt-vm1 --name leaf",
                "delete --force pbt-vm1.mid",
            ]),
            FailureSignature {
                kind: FailureKind::ModelDivergence {
                    command_family: CommandFamily::DeleteSnapshot,
                    expected_outcome: ExpectedOutcome::Success,
                    actual_outcome: ActualOutcomeSignature::Success,
                    mismatch_kinds: BTreeSet::from([
                        MismatchKind::SnapshotMetadata,
                        MismatchKind::SnapshotChildrenTree,
                    ]),
                },
            },
        ),
        (
            SimulatorFault::DuplicateRestartSkipsReboot,
            parse_seq(&[
                "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
                "snapshot pbt-vm1 --restart --name s1",
                "snapshot pbt-vm1 --restart --name s1",
            ]),
            FailureSignature {
                kind: FailureKind::ModelDivergence {
                    command_family: CommandFamily::Snapshot,
                    expected_outcome: ExpectedOutcome::Rejected(RejectionKind::SnapshotNameTaken),
                    actual_outcome: ActualOutcomeSignature::Rejected(
                        RejectionKind::SnapshotNameTaken,
                    ),
                    mismatch_kinds: BTreeSet::from([MismatchKind::BootIdentity(
                        BootIdentityReason::ReusedAcrossEras,
                    )]),
                },
            },
        ),
        (
            SimulatorFault::SwallowedMissingInstanceInBatch,
            parse_seq(&[
                "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
                "stop pbt-vm1",
                "start pbt-vm1 pbt-missing",
            ]),
            FailureSignature {
                kind: FailureKind::ModelDivergence {
                    command_family: CommandFamily::Start,
                    expected_outcome: ExpectedOutcome::Rejected(RejectionKind::MissingInstance),
                    actual_outcome: ActualOutcomeSignature::Success,
                    mismatch_kinds: BTreeSet::from([
                        MismatchKind::LifecycleState,
                        MismatchKind::Ipv4Liveness,
                        MismatchKind::InfoRuntimeField,
                    ]),
                },
            },
        ),
        (
            SimulatorFault::GhostDeletedInstance,
            parse_seq(&[
                "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
                "stop pbt-vm1",
                "snapshot pbt-vm1 --name s1",
                "delete --force pbt-vm1",
            ]),
            FailureSignature {
                kind: FailureKind::ModelDivergence {
                    command_family: CommandFamily::DeleteInstance,
                    expected_outcome: ExpectedOutcome::Success,
                    actual_outcome: ActualOutcomeSignature::Success,
                    mismatch_kinds: BTreeSet::from([
                        MismatchKind::UnexpectedInstance,
                        MismatchKind::DeletedInstanceStillPresent,
                        MismatchKind::SnapshotSet,
                    ]),
                },
            },
        ),
        (
            SimulatorFault::RestartPreservesBootId,
            parse_seq(&[
                "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
                "restart pbt-vm1",
            ]),
            FailureSignature {
                kind: FailureKind::ModelDivergence {
                    command_family: CommandFamily::Restart,
                    expected_outcome: ExpectedOutcome::Success,
                    actual_outcome: ActualOutcomeSignature::Success,
                    mismatch_kinds: BTreeSet::from([MismatchKind::BootIdentity(
                        BootIdentityReason::ReusedAcrossEras,
                    )]),
                },
            },
        ),
        (
            SimulatorFault::RestoreLeavesHeadUnchanged,
            parse_seq(&[
                "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
                "stop pbt-vm1",
                "snapshot pbt-vm1 --name s1",
                "snapshot pbt-vm1 --name s2",
                "restore --destructive pbt-vm1.s1",
                "snapshot pbt-vm1 --name s3",
            ]),
            FailureSignature {
                kind: FailureKind::ModelDivergence {
                    command_family: CommandFamily::Snapshot,
                    expected_outcome: ExpectedOutcome::Success,
                    actual_outcome: ActualOutcomeSignature::Success,
                    mismatch_kinds: BTreeSet::from([
                        MismatchKind::SnapshotMetadata,
                        MismatchKind::SnapshotChildrenTree,
                    ]),
                },
            },
        ),
        (
            SimulatorFault::CloneCopiesSnapshots,
            parse_seq(&[
                "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
                "stop pbt-vm1",
                "snapshot pbt-vm1 --name s1",
                "clone pbt-vm1",
            ]),
            FailureSignature {
                kind: FailureKind::ModelDivergence {
                    command_family: CommandFamily::Clone,
                    expected_outcome: ExpectedOutcome::Success,
                    actual_outcome: ActualOutcomeSignature::Success,
                    mismatch_kinds: BTreeSet::from([
                        MismatchKind::SnapshotCount,
                        MismatchKind::SnapshotSet,
                    ]),
                },
            },
        ),
    ];

    assert_eq!(cases.len(), SimulatorFault::ALL.len());

    let mut observed_signatures = BTreeSet::new();
    for (fault, seq, expected_sig) in cases {
        let mut sim = SimulatedAdapter::new(Some(fault));
        let trace = TestRunner::run_actions(&mut sim, &config, &seq, &RunnerOptions::default())
            .expect("valid config");

        assert_eq!(
            trace.status,
            TraceStatus::Failed,
            "fault {fault:?} should fail"
        );
        let actual_sig = trace
            .failure_signature
            .expect("failed trace must carry signature");
        assert_eq!(
            actual_sig, expected_sig,
            "exact signature mismatch for fault {fault:?}"
        );
        observed_signatures.insert(actual_sig);
    }

    assert_eq!(observed_signatures.len(), 10);
}

#[test]
fn failure_signature_is_invariant_across_target_count_and_step_index() {
    let config = ModelConfig::default();

    let two_vm_seq = parse_seq(&[
        "launch pbt-alpha1 --cpus 2 --memory 1024M --disk 5120M",
        "launch pbt-beta2 --cpus 1 --memory 1280M --disk 6144M",
        "stop pbt-alpha1",
        "start pbt-alpha1",
        "stop --force --all",
    ]);
    let one_vm_seq = parse_seq(&[
        "launch pbt-short --cpus 1 --memory 768M --disk 5120M",
        "stop --force pbt-short",
    ]);

    let mut sim_a = SimulatedAdapter::new(Some(SimulatorFault::SilentForceStopFailureOnRunning));
    let trace_a =
        TestRunner::run_actions(&mut sim_a, &config, &two_vm_seq, &RunnerOptions::default())
            .unwrap();
    assert_eq!(trace_a.failing_step, Some(4));

    let mut sim_b = SimulatedAdapter::new(Some(SimulatorFault::SilentForceStopFailureOnRunning));
    let trace_b =
        TestRunner::run_actions(&mut sim_b, &config, &one_vm_seq, &RunnerOptions::default())
            .unwrap();
    assert_eq!(trace_b.failing_step, Some(1));

    assert_eq!(trace_a.failure_signature, trace_b.failure_signature);
}

struct ScriptedMockAdapter {
    preflight_error: Option<AdapterError>,
    initial_reset_error: Option<AdapterError>,
    step_mutation_error: Option<AdapterError>,
    cleanup_reset_error: Option<AdapterError>,
    reset_calls: usize,
    execute_calls: usize,
    inner_sim: SimulatedAdapter,
}

impl ScriptedMockAdapter {
    fn new() -> Self {
        Self {
            preflight_error: None,
            initial_reset_error: None,
            step_mutation_error: None,
            cleanup_reset_error: None,
            reset_calls: 0,
            execute_calls: 0,
            inner_sim: SimulatedAdapter::new(None),
        }
    }
}

impl MultipassAdapter for ScriptedMockAdapter {
    fn configured_environment(&self, config: &ModelConfig) -> EnvironmentMetadata {
        EnvironmentMetadata {
            adapter_kind: "multipass-cli".to_string(),
            multipass_client_version: None,
            multipassd_version: None,
            backend_driver: None,
            pinned_image: config.pinned_image.clone(),
            simulator_fault: None,
            command_timeout_ms: Some(1234),
            ssh_stabilization_ms: Some(456),
            max_output_bytes: Some(8192),
        }
    }

    fn environment_info(
        &mut self,
        config: &ModelConfig,
    ) -> Result<EnvironmentMetadata, AdapterError> {
        if let Some(ref err) = self.preflight_error {
            return Err(err.clone());
        }
        Ok(self.configured_environment(config))
    }

    fn reset(&mut self, config: &ModelConfig) -> Result<ObservationBundle, AdapterError> {
        self.reset_calls += 1;
        if self.reset_calls == 1
            && let Some(ref err) = self.initial_reset_error
        {
            return Err(err.clone());
        }
        if self.reset_calls >= 2
            && let Some(ref err) = self.cleanup_reset_error
        {
            return Err(err.clone());
        }
        self.inner_sim.reset(config)
    }

    fn execute(
        &mut self,
        action: &MultipassAction,
        config: &ModelConfig,
    ) -> Result<CommandReceipt, AdapterError> {
        self.execute_calls += 1;
        if let Some(ref err) = self.step_mutation_error {
            return Err(err.clone());
        }
        self.inner_sim.execute(action, config)
    }

    fn observe(
        &mut self,
        expected_state: &MultipassState,
        config: &ModelConfig,
    ) -> Result<ObservationBundle, AdapterError> {
        self.inner_sim.observe(expected_state, config)
    }
}

#[test]
fn setup_failures_preserve_environment_and_phase_distinct_signatures_with_zero_steps() {
    let config = ModelConfig::default();
    let actions = parse_seq(&["launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M"]);

    // 1. Preflight timeout: must NOT call reset() or execute(), and still saves configured timeouts.
    let mut mock_pre = ScriptedMockAdapter::new();
    mock_pre.preflight_error = Some(AdapterError::TimedOut {
        command: "multipass version --format=json".into(),
        timeout_ms: 1234,
    });
    let pre_trace =
        TestRunner::run_actions(&mut mock_pre, &config, &actions, &RunnerOptions::default())
            .unwrap();
    assert_eq!(mock_pre.reset_calls, 0);
    assert_eq!(mock_pre.execute_calls, 0);
    assert!(pre_trace.steps.is_empty());
    assert_eq!(pre_trace.status, TraceStatus::InfrastructureError);
    assert_eq!(
        pre_trace
            .environment
            .as_ref()
            .and_then(|e| e.command_timeout_ms),
        Some(1234)
    );
    assert_eq!(
        pre_trace.setup_error.as_ref().map(|s| s.phase),
        Some(ExecutionPhase::Preflight)
    );

    // 2. InitialReset dirty failure: calls reset() once, skips execute(), preserves structured error.
    let mut mock_reset = ScriptedMockAdapter::new();
    mock_reset.initial_reset_error = Some(AdapterError::DirtyAfterReset {
        observation: Box::new(RawObservation::default()),
        mismatches: vec![Mismatch {
            kind: MismatchKind::UnexpectedInstance,
            subject: "list[ghost]".into(),
            expected: "absent".into(),
            actual: "present".into(),
        }],
    });
    let reset_trace = TestRunner::run_actions(
        &mut mock_reset,
        &config,
        &actions,
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(mock_reset.reset_calls, 1);
    assert_eq!(mock_reset.execute_calls, 0);
    assert!(reset_trace.steps.is_empty());
    assert_eq!(
        reset_trace.failure_signature,
        Some(FailureSignature {
            kind: FailureKind::AdapterInfrastructure {
                phase: ExecutionPhase::InitialReset,
                error_kind: AdapterErrorKind::DirtyAfterReset,
            },
        })
    );

    // 3. StepMutation timeout must NOT match Preflight timeout signature!
    let mut mock_step = ScriptedMockAdapter::new();
    mock_step.step_mutation_error = Some(AdapterError::TimedOut {
        command: "multipass launch".into(),
        timeout_ms: 1234,
    });
    let step_trace =
        TestRunner::run_actions(&mut mock_step, &config, &actions, &RunnerOptions::default())
            .unwrap();
    assert_eq!(step_trace.steps.len(), 1);
    assert_ne!(pre_trace.failure_signature, step_trace.failure_signature);
}

struct ChunkThenErrorReader {
    sent_chunk: bool,
}

impl Read for ChunkThenErrorReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.sent_chunk {
            self.sent_chunk = true;
            let data = b"{\"list\": [";
            let n = data.len().min(buf.len());
            buf[..n].copy_from_slice(&data[..n]);
            Ok(n)
        } else {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "injected mid-stream pipe read failure",
            ))
        }
    }
}

struct InfiniteChunkReader;

impl Read for InfiniteChunkReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(b'x');
        Ok(buf.len())
    }
}

#[test]
fn stream_drain_enforces_fairness_budget_output_cap_and_pipe_io_errors() {
    // 1. Mid-stream io::Error after a chunk propagates as AdapterError::PipeIo, never Eof!
    let mut err_reader = ChunkThenErrorReader { sent_chunk: false };
    let res = collect_stream_bounded(
        "multipass list --format=json",
        "stdout",
        &mut err_reader,
        MAX_DRAIN_BYTES_PER_PASS,
        1024 * 1024,
    );
    assert!(matches!(
        res,
        Err(AdapterError::PipeIo { ref stream, .. }) if stream == "stdout"
    ));

    // 2. Infinite reader returns BudgetReached every 64 KiB and LimitExceeded past 256 KiB!
    let mut inf = InfiniteChunkReader;
    let mut buf = Vec::new();
    let cap = 256 * 1024;
    for pass in 1..=4 {
        let outcome =
            drain_nonblocking_stream(&mut inf, &mut buf, MAX_DRAIN_BYTES_PER_PASS, cap).unwrap();
        assert_eq!(outcome, DrainOutcome::BudgetReached);
        assert_eq!(buf.len(), pass * MAX_DRAIN_BYTES_PER_PASS);
    }
    let fifth =
        drain_nonblocking_stream(&mut inf, &mut buf, MAX_DRAIN_BYTES_PER_PASS, cap).unwrap();
    assert_eq!(fifth, DrainOutcome::LimitExceeded);
    assert_eq!(buf.len(), cap);
}

#[test]
fn pre_adapter_validation_and_non_masking_post_run_cleanup() {
    // Unsupported schema_version rejected:
    assert!(matches!(
        TraceArtifact::from_json_str_validated(r#"{"schema_version": 99, "actions": []}"#),
        Err(TraceLoadError::Validation(
            TraceValidationError::UnsupportedSchemaVersion {
                found: 99,
                supported: 1
            }
        ))
    ));
    assert!(matches!(
        TraceArtifact::from_json_str_validated(r#"{"schema_version": 0, "actions": []}"#),
        Err(TraceLoadError::Validation(
            TraceValidationError::UnsupportedSchemaVersion {
                found: 0,
                supported: 1
            }
        ))
    ));

    // Invalid ModelConfig rejected before touching adapter:
    let bad_cfg = ModelConfig {
        max_instances: 2,
        max_running_instances: 5,
        ..ModelConfig::default()
    };
    let mut mock = ScriptedMockAdapter::new();
    let res = TestRunner::run_actions(&mut mock, &bad_cfg, &[], &RunnerOptions::default());
    assert!(res.is_err());
    assert_eq!(mock.reset_calls, 0);
    assert_eq!(mock.execute_calls, 0);

    // Cleanup failure must NOT mask a failing test's status or signature:
    let mut failing_cleanup_adapter = ScriptedMockAdapter::new();
    failing_cleanup_adapter
        .inner_sim
        .set_fault(Some(SimulatorFault::ResumeRotatesBootId));
    failing_cleanup_adapter.cleanup_reset_error = Some(AdapterError::DaemonUnreachable {
        command: "multipass delete --all --force".into(),
        stderr: "socket closed during cleanup".into(),
    });
    let seq = parse_seq(&[
        "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
        "suspend pbt-vm1",
        "start pbt-vm1",
    ]);
    let trace = TestRunner::run_actions(
        &mut failing_cleanup_adapter,
        &ModelConfig::default(),
        &seq,
        &RunnerOptions {
            cleanup_policy: CleanupPolicy::Always,
            generation: None,
        },
    )
    .unwrap();

    assert_eq!(trace.status, TraceStatus::Failed);
    assert!(matches!(
        trace.failure_signature,
        Some(FailureSignature {
            kind: FailureKind::ModelDivergence {
                command_family: CommandFamily::Start,
                ..
            }
        })
    ));
    let cleanup = trace.cleanup.expect("cleanup report present");
    assert!(cleanup.attempted);
    assert!(!cleanup.succeeded);
}

#[test]
fn cancel_before_initial_reset_performs_zero_resets_even_under_always_cleanup() {
    use multipass_pbt::runner::{RunControl, RunProgressEvent};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct ResetCountingAdapter {
        inner: SimulatedAdapter,
        reset_calls: usize,
        cancel_after_preflight: Option<std::sync::Arc<AtomicBool>>,
    }

    impl MultipassAdapter for ResetCountingAdapter {
        fn configured_environment(
            &self,
            config: &ModelConfig,
        ) -> multipass_pbt::adapter::EnvironmentMetadata {
            self.inner.configured_environment(config)
        }
        fn environment_info(
            &mut self,
            config: &ModelConfig,
        ) -> Result<multipass_pbt::adapter::EnvironmentMetadata, multipass_pbt::adapter::AdapterError>
        {
            let res = self.inner.environment_info(config);
            if let Some(flag) = &self.cancel_after_preflight {
                flag.store(true, Ordering::Relaxed);
            }
            res
        }
        fn reset(
            &mut self,
            config: &ModelConfig,
        ) -> Result<multipass_pbt::adapter::ObservationBundle, multipass_pbt::adapter::AdapterError>
        {
            self.reset_calls += 1;
            self.inner.reset(config)
        }
        fn execute(
            &mut self,
            action: &MultipassAction,
            config: &ModelConfig,
        ) -> Result<multipass_pbt::adapter::CommandReceipt, multipass_pbt::adapter::AdapterError>
        {
            self.inner.execute(action, config)
        }
        fn observe(
            &mut self,
            expected: &multipass_pbt::model::MultipassState,
            config: &ModelConfig,
        ) -> Result<multipass_pbt::adapter::ObservationBundle, multipass_pbt::adapter::AdapterError>
        {
            self.inner.observe(expected, config)
        }
    }

    let config = ModelConfig::default();
    let actions = vec![MultipassAction::Launch {
        vm: "vm1".into(),
        spec: config.min_valid_spec(),
    }];

    // Cancel set during Preflight -> stops BEFORE InitialReset with ZERO reset calls.
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let mut adapter = ResetCountingAdapter {
        inner: SimulatedAdapter::new(None),
        reset_calls: 0,
        cancel_after_preflight: Some(cancel.clone()),
    };
    let mut phases = Vec::new();
    let trace = TestRunner::run_actions_with_hooks(
        &mut adapter,
        &config,
        &actions,
        &RunnerOptions {
            cleanup_policy: CleanupPolicy::Always,
            generation: None,
        },
        RunControl {
            cancel: Some(&cancel),
            pause: None,
            pacing_delay_ms: 0,
        },
        &mut |ev| {
            if let RunProgressEvent::PhaseStarted(p) = ev {
                phases.push(p);
            }
        },
    )
    .expect("pre-reset cancel must succeed");

    assert_eq!(trace.status, TraceStatus::Cancelled);
    assert!(trace.steps.is_empty());
    assert!(trace.cleanup.is_none());
    assert_eq!(
        adapter.reset_calls, 0,
        "must perform zero wipes before InitialReset"
    );
    assert_eq!(phases, vec![ExecutionPhase::Preflight]);
}

#[test]
fn cancel_after_first_step_applies_cleanup_policy_and_retains_inflight_failure() {
    use multipass_pbt::runner::{RunControl, RunProgressEvent};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct CountingSim {
        inner: SimulatedAdapter,
        reset_calls: usize,
    }

    impl MultipassAdapter for CountingSim {
        fn configured_environment(
            &self,
            config: &ModelConfig,
        ) -> multipass_pbt::adapter::EnvironmentMetadata {
            self.inner.configured_environment(config)
        }
        fn environment_info(
            &mut self,
            config: &ModelConfig,
        ) -> Result<multipass_pbt::adapter::EnvironmentMetadata, multipass_pbt::adapter::AdapterError>
        {
            self.inner.environment_info(config)
        }
        fn reset(
            &mut self,
            config: &ModelConfig,
        ) -> Result<multipass_pbt::adapter::ObservationBundle, multipass_pbt::adapter::AdapterError>
        {
            self.reset_calls += 1;
            self.inner.reset(config)
        }
        fn execute(
            &mut self,
            action: &MultipassAction,
            config: &ModelConfig,
        ) -> Result<multipass_pbt::adapter::CommandReceipt, multipass_pbt::adapter::AdapterError>
        {
            self.inner.execute(action, config)
        }
        fn observe(
            &mut self,
            expected: &multipass_pbt::model::MultipassState,
            config: &ModelConfig,
        ) -> Result<multipass_pbt::adapter::ObservationBundle, multipass_pbt::adapter::AdapterError>
        {
            self.inner.observe(expected, config)
        }
    }

    let config = ModelConfig::default();
    let actions = vec![
        MultipassAction::Launch {
            vm: "vm1".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: multipass_pbt::model::TargetSelector::Names(vec!["vm1".into()]),
            force: false,
        },
    ];

    for (policy, expected_resets, expected_cleanup_attempted) in [
        (CleanupPolicy::Always, 2usize, true),
        (CleanupPolicy::OnSuccessOnly, 1usize, false),
        (CleanupPolicy::Never, 1usize, false),
    ] {
        let cancel = AtomicBool::new(false);
        let mut adapter = CountingSim {
            inner: SimulatedAdapter::new(None),
            reset_calls: 0,
        };
        let trace = TestRunner::run_actions_with_hooks(
            &mut adapter,
            &config,
            &actions,
            &RunnerOptions {
                cleanup_policy: policy,
                generation: None,
            },
            RunControl {
                cancel: Some(&cancel),
                pause: None,
                pacing_delay_ms: 0,
            },
            &mut |ev| {
                if let RunProgressEvent::StepCompleted { index: 0, .. } = ev {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        )
        .expect("cancel after step 0");

        assert_eq!(trace.status, TraceStatus::Cancelled);
        assert_eq!(trace.steps.len(), 1);
        assert_eq!(adapter.reset_calls, expected_resets, "policy={policy:?}");
        assert_eq!(
            trace.cleanup.as_ref().expect("cleanup").attempted,
            expected_cleanup_attempted
        );
    }

    // Clicking Stop while an in-flight step is running must retain a real failure on that step.
    let fail_actions = vec![
        MultipassAction::Launch {
            vm: "vm1".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: multipass_pbt::model::TargetSelector::Names(vec!["vm1".into()]),
            force: true,
        },
    ];
    let cancel_mid_fail = AtomicBool::new(false);
    let mut faulty = SimulatedAdapter::new(Some(SimulatorFault::SilentForceStopFailureOnRunning));
    let failed_trace = TestRunner::run_actions_with_hooks(
        &mut faulty,
        &config,
        &fail_actions,
        &RunnerOptions::default(),
        RunControl {
            cancel: Some(&cancel_mid_fail),
            pause: None,
            pacing_delay_ms: 0,
        },
        &mut |ev| {
            if let RunProgressEvent::StepStarted { index: 1, .. } = ev {
                cancel_mid_fail.store(true, Ordering::Relaxed);
            }
        },
    )
    .expect("in-flight failure must be retained");

    assert_eq!(failed_trace.status, TraceStatus::Failed);
    assert_eq!(failed_trace.failing_step, Some(1));
    assert!(failed_trace.failure_signature.is_some());
}

#[test]
fn passed_validation_rejects_partial_or_zero_step_nonempty_trace_and_excludes_pacing() {
    use multipass_pbt::runner::RunControl;
    use multipass_pbt::trace::TraceValidationError;

    let config = ModelConfig::default();

    // 1. 0-action Passed trace validates (`0 == 0`).
    let mut empty_passed = TraceArtifact::new_planned(config.clone(), Vec::new(), None).unwrap();
    empty_passed.status = TraceStatus::Passed;
    assert!(empty_passed.validate().is_ok());

    // 2. 2-action trace marked Passed with 0 executed steps MUST fail validation.
    let actions = vec![
        MultipassAction::Launch {
            vm: "vm1".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: multipass_pbt::model::TargetSelector::Names(vec!["vm1".into()]),
            force: false,
        },
    ];
    let mut bad_passed = TraceArtifact::new_planned(config.clone(), actions.clone(), None).unwrap();
    bad_passed.status = TraceStatus::Passed;
    assert_eq!(
        bad_passed.validate(),
        Err(TraceValidationError::IncompletePassedTrace {
            actions: 2,
            steps: 0,
        })
    );

    // 3. Pacing delay between steps is excluded from command_duration_ms and step_duration_ms.
    let mut sim = SimulatedAdapter::new(None);
    let paced = TestRunner::run_actions_with_hooks(
        &mut sim,
        &config,
        &actions,
        &RunnerOptions::default(),
        RunControl {
            cancel: None,
            pause: None,
            pacing_delay_ms: 60,
        },
        &mut |_| {},
    )
    .expect("paced run");

    assert_eq!(paced.status, TraceStatus::Passed);
    assert!(
        paced.total_duration_ms >= 50,
        "total wall time includes pacing"
    );
    for step in &paced.steps {
        let step_ms = step.step_duration_ms.expect("step_duration_ms recorded");
        assert!(
            step_ms < 50,
            "step_duration_ms ({step_ms}ms) must exclude 60ms pacing delay"
        );
        let cmd_ms = step.receipt.as_ref().expect("receipt").duration_ms;
        assert!(
            cmd_ms < 50,
            "command duration_ms ({cmd_ms}ms) must exclude 60ms pacing delay"
        );
    }
}
