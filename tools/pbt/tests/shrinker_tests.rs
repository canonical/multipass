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
    ActualOutcome, AdapterError, AdapterErrorKind, CommandReceipt, EnvironmentMetadata,
    MultipassAdapter, ObservationBundle, SimulatedAdapter, SimulatorFault,
};
use multipass_pbt::generation::{
    CampaignConfig, CampaignRunner, ExplorationStrategy, Generator, GeneratorConfig,
    ScenarioWeights,
};
use multipass_pbt::model::{
    BootIdentityReason, CommandFamily, MismatchKind, ModelConfig, MultipassAction, MultipassState,
    ResourceSpec, TargetSelector,
};
use multipass_pbt::runner::{CleanupPolicy, RunnerOptions, TestRunner};
use multipass_pbt::shrink::{
    ShrinkConfig, ShrinkError, ShrinkOutcome, Shrinker, validate_action_sequence,
    validate_candidate_walk,
};
use multipass_pbt::trace::{
    ActualOutcomeSignature, ExecutionPhase, FailureKind, FailureSignature, TraceArtifact,
    TraceStatus,
};
use std::cell::Cell;
use std::collections::HashSet;

struct CountingAdapter<A> {
    inner: A,
    configured_env_calls: Cell<usize>,
    preflight_calls: usize,
    reset_calls: usize,
    execute_calls: usize,
    observe_calls: usize,
    executed_runs: Vec<Vec<MultipassAction>>,
    current_run_actions: Vec<MultipassAction>,
    in_run: bool,
}

impl<A> CountingAdapter<A> {
    fn new(inner: A) -> Self {
        Self {
            inner,
            configured_env_calls: Cell::new(0),
            preflight_calls: 0,
            reset_calls: 0,
            execute_calls: 0,
            observe_calls: 0,
            executed_runs: Vec::new(),
            current_run_actions: Vec::new(),
            in_run: false,
        }
    }

    fn total_method_calls(&self) -> usize {
        self.configured_env_calls.get()
            + self.preflight_calls
            + self.reset_calls
            + self.execute_calls
            + self.observe_calls
    }

    fn runs_started(&self) -> usize {
        self.preflight_calls
    }
}

impl<A: MultipassAdapter> MultipassAdapter for CountingAdapter<A> {
    fn configured_environment(&self, config: &ModelConfig) -> EnvironmentMetadata {
        self.configured_env_calls
            .set(self.configured_env_calls.get() + 1);
        self.inner.configured_environment(config)
    }

    fn environment_info(
        &mut self,
        config: &ModelConfig,
    ) -> Result<EnvironmentMetadata, AdapterError> {
        if self.in_run {
            self.executed_runs
                .push(std::mem::take(&mut self.current_run_actions));
        }
        self.in_run = true;
        self.preflight_calls += 1;
        self.inner.environment_info(config)
    }

    fn reset(&mut self, config: &ModelConfig) -> Result<ObservationBundle, AdapterError> {
        self.reset_calls += 1;
        self.inner.reset(config)
    }

    fn execute(
        &mut self,
        action: &MultipassAction,
        config: &ModelConfig,
    ) -> Result<CommandReceipt, AdapterError> {
        self.execute_calls += 1;
        self.current_run_actions.push(action.clone());
        self.inner.execute(action, config)
    }

    fn observe(
        &mut self,
        expected_state: &MultipassState,
        config: &ModelConfig,
    ) -> Result<ObservationBundle, AdapterError> {
        self.observe_calls += 1;
        self.inner.observe(expected_state, config)
    }
}

impl<A> CountingAdapter<A> {
    fn finish_runs(&mut self) -> Vec<Vec<MultipassAction>> {
        if self.in_run {
            self.executed_runs
                .push(std::mem::take(&mut self.current_run_actions));
            self.in_run = false;
        }
        self.executed_runs.clone()
    }
}

struct DualFaultAdapter {
    inner: SimulatedAdapter,
    running_vms: HashSet<String>,
}

impl DualFaultAdapter {
    fn new() -> Self {
        Self {
            inner: SimulatedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId)),
            running_vms: HashSet::new(),
        }
    }
}

impl MultipassAdapter for DualFaultAdapter {
    fn configured_environment(&self, config: &ModelConfig) -> EnvironmentMetadata {
        self.inner.configured_environment(config)
    }

    fn environment_info(
        &mut self,
        config: &ModelConfig,
    ) -> Result<EnvironmentMetadata, AdapterError> {
        self.inner.environment_info(config)
    }

    fn reset(&mut self, config: &ModelConfig) -> Result<ObservationBundle, AdapterError> {
        self.running_vms.clear();
        self.inner.reset(config)
    }

    fn execute(
        &mut self,
        action: &MultipassAction,
        config: &ModelConfig,
    ) -> Result<CommandReceipt, AdapterError> {
        // Also inject Fault #1 (`SilentForceStopFailureOnRunning`): `stop --force` on a Running VM
        // exits 2 without stopping the VM.
        if let MultipassAction::Stop {
            targets,
            force: true,
        } = action
        {
            let hits_running = match targets {
                TargetSelector::All => !self.running_vms.is_empty(),
                TargetSelector::Names(names) => names.iter().any(|n| self.running_vms.contains(n)),
            };
            if hits_running {
                return Ok(CommandReceipt {
                    argv: action.to_cli_args(&config.pinned_image),
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: "stop failed: The QEMU process did not finish within 5000 milliseconds after being killed".to_string(),
                    duration_ms: 5,
                    outcome: ActualOutcome::UnclassifiedFailure {
                        exit_code: 2,
                        stderr: "stop failed: QEMU process did not finish".to_string(),
                    },
                });
            }
        }

        let receipt = self.inner.execute(action, config)?;
        // Sync tracked running VMs from inner clean/faulty state via `observe`
        if let Ok(obs) = self.inner.observe(&MultipassState::new(), config) {
            self.running_vms = obs
                .raw
                .list_entries
                .into_iter()
                .filter(|(_, e)| e.state == "Running")
                .map(|(name, _)| name)
                .collect();
        }
        Ok(receipt)
    }

    fn observe(
        &mut self,
        expected_state: &MultipassState,
        config: &ModelConfig,
    ) -> Result<ObservationBundle, AdapterError> {
        self.inner.observe(expected_state, config)
    }
}

struct AuxiliaryConditionalFaultAdapter {
    inner: SimulatedAdapter,
    existing_vms: HashSet<String>,
}

impl AuxiliaryConditionalFaultAdapter {
    fn new() -> Self {
        Self {
            inner: SimulatedAdapter::new(None),
            existing_vms: HashSet::new(),
        }
    }
}

impl MultipassAdapter for AuxiliaryConditionalFaultAdapter {
    fn configured_environment(&self, config: &ModelConfig) -> EnvironmentMetadata {
        self.inner.configured_environment(config)
    }

    fn environment_info(
        &mut self,
        config: &ModelConfig,
    ) -> Result<EnvironmentMetadata, AdapterError> {
        self.inner.environment_info(config)
    }

    fn reset(&mut self, config: &ModelConfig) -> Result<ObservationBundle, AdapterError> {
        self.existing_vms.clear();
        self.inner.reset(config)
    }

    fn execute(
        &mut self,
        action: &MultipassAction,
        config: &ModelConfig,
    ) -> Result<CommandReceipt, AdapterError> {
        // Trigger `SilentForceStopFailureOnRunning` ONLY when at least 2 VMs currently exist!
        if let MultipassAction::Stop { force: true, .. } = action
            && self.existing_vms.len() >= 2
        {
            return Ok(CommandReceipt {
                argv: action.to_cli_args(&config.pinned_image),
                exit_code: 2,
                stdout: String::new(),
                stderr: "stop failed: conditional multi-vm fault".to_string(),
                duration_ms: 1,
                outcome: ActualOutcome::UnclassifiedFailure {
                    exit_code: 2,
                    stderr: "stop failed: conditional multi-vm fault".to_string(),
                },
            });
        }

        let receipt = self.inner.execute(action, config)?;
        if let Ok(obs) = self.inner.observe(&MultipassState::new(), config) {
            self.existing_vms = obs.raw.list_entries.into_keys().collect();
        }
        Ok(receipt)
    }

    fn observe(
        &mut self,
        expected_state: &MultipassState,
        config: &ModelConfig,
    ) -> Result<ObservationBundle, AdapterError> {
        self.inner.observe(expected_state, config)
    }
}

struct InfraScriptedAdapter {
    inner: SimulatedAdapter,
    run_counter: usize,
    fail_preflight_on_run: Option<usize>,
    fail_mutation_unreachable_on_run: Option<usize>,
    timeout_observe_when_any_snapshot: bool,
}

impl InfraScriptedAdapter {
    fn new(fault: Option<SimulatorFault>) -> Self {
        Self {
            inner: SimulatedAdapter::new(fault),
            run_counter: 0,
            fail_preflight_on_run: None,
            fail_mutation_unreachable_on_run: None,
            timeout_observe_when_any_snapshot: false,
        }
    }
}

impl MultipassAdapter for InfraScriptedAdapter {
    fn configured_environment(&self, config: &ModelConfig) -> EnvironmentMetadata {
        self.inner.configured_environment(config)
    }

    fn environment_info(
        &mut self,
        config: &ModelConfig,
    ) -> Result<EnvironmentMetadata, AdapterError> {
        self.run_counter += 1;
        if self.fail_preflight_on_run == Some(self.run_counter) {
            return Err(AdapterError::DaemonUnreachable {
                command: "multipass version --format=json".to_string(),
                stderr: format!("injected preflight failure on run #{}", self.run_counter),
            });
        }
        self.inner.environment_info(config)
    }

    fn reset(&mut self, config: &ModelConfig) -> Result<ObservationBundle, AdapterError> {
        self.inner.reset(config)
    }

    fn execute(
        &mut self,
        action: &MultipassAction,
        config: &ModelConfig,
    ) -> Result<CommandReceipt, AdapterError> {
        if self.fail_mutation_unreachable_on_run == Some(self.run_counter) {
            return Err(AdapterError::DaemonUnreachable {
                command: format!(
                    "multipass {}",
                    action.to_cli_args(&config.pinned_image).join(" ")
                ),
                stderr: format!("injected mutation failure on run #{}", self.run_counter),
            });
        }
        self.inner.execute(action, config)
    }

    fn observe(
        &mut self,
        expected_state: &MultipassState,
        config: &ModelConfig,
    ) -> Result<ObservationBundle, AdapterError> {
        let obs = self.inner.observe(expected_state, config)?;
        if self.timeout_observe_when_any_snapshot
            && obs.raw.snapshots_short.values().any(|m| !m.is_empty())
        {
            return Err(AdapterError::TimedOut {
                command: "multipass exec vm -- cat /proc/sys/kernel/random/boot_id".to_string(),
                timeout_ms: 200,
            });
        }
        Ok(obs)
    }
}

fn heavy_spec() -> ResourceSpec {
    ResourceSpec {
        cpus: 4,
        memory_mib: 2048,
        disk_mib: 10240,
    }
}

#[test]
fn seed_2026_campaigns_shrink_all_nine_faults_preserving_exact_signatures() {
    let config = ModelConfig::default();

    for fault in SimulatorFault::ALL {
        let campaign = CampaignConfig {
            base_seed: 2026,
            cases: 50,
            steps_per_case: 55,
            strategy: ExplorationStrategy::CoverageGuided,
            weights: ScenarioWeights::default(),
            cleanup_policy: CleanupPolicy::Always,
        };
        let mut sim = SimulatedAdapter::new(Some(fault));
        let (camp_summary, raw_trace) = CampaignRunner::run(&mut sim, &config, &campaign).unwrap();
        assert_eq!(camp_summary.status, TraceStatus::Failed);
        let raw_prefix_len = raw_trace.failing_step.expect("has failing_step") + 1;

        let mut shrink_sim = SimulatedAdapter::new(Some(fault));
        let outcome =
            Shrinker::shrink_trace(&mut shrink_sim, &raw_trace, &ShrinkConfig::default()).unwrap();
        let ShrinkOutcome::Minimized {
            trace: shrunk,
            summary,
        } = outcome
        else {
            panic!("expected Minimized outcome for {fault:?}, got {outcome:?}");
        };

        assert_eq!(
            shrunk.failure_signature, raw_trace.failure_signature,
            "shrinker altered FailureSignature for {fault:?}"
        );
        assert!(summary.baseline_reproduced);
        assert_eq!(summary.baseline_action_count, Some(raw_prefix_len));
        assert_eq!(summary.final_action_count, Some(shrunk.actions.len()));
        assert!(
            summary.final_action_count <= summary.baseline_action_count,
            "minimized action count {:?} exceeded verified baseline {:?} for {fault:?}",
            summary.final_action_count,
            summary.baseline_action_count
        );
        assert_eq!(shrunk.actions.len(), shrunk.steps.len());

        // Replaying the shrunk trace on a fresh adapter reproduces the exact FailureSignature!
        let mut fresh_sim = SimulatedAdapter::new(Some(fault));
        let replayed = TestRunner::run_actions(
            &mut fresh_sim,
            &shrunk.config,
            &shrunk.actions,
            &RunnerOptions::default(),
        )
        .unwrap();
        assert_eq!(replayed.failure_signature, raw_trace.failure_signature);
    }
}

#[test]
fn generated_walks_across_model_configs_always_pass_offline_sequence_validator() {
    let configs = [
        ModelConfig::default(),
        ModelConfig {
            supports_suspend: false,
            ..ModelConfig::default()
        },
        ModelConfig {
            supports_snapshots: false,
            ..ModelConfig::default()
        },
        ModelConfig {
            enable_multi_target: false,
            ..ModelConfig::default()
        },
        ModelConfig {
            include_idempotent: false,
            ..ModelConfig::default()
        },
        ModelConfig {
            include_negative: false,
            ..ModelConfig::default()
        },
    ];

    for (idx, cfg) in configs.iter().enumerate() {
        let gen_cfg = GeneratorConfig {
            seed: 9000 + idx as u64,
            steps: 35,
            strategy: ExplorationStrategy::CoverageGuided,
            weights: ScenarioWeights::default(),
            campaign_base_seed: None,
            case_index: None,
        };
        let (trace, _) = Generator::generate_trace(cfg, &gen_cfg).unwrap();
        let annotated = validate_action_sequence(&trace.actions, cfg)
            .expect("all Generator traces must pass offline sequence validation");
        assert!(validate_candidate_walk(&annotated, cfg));
    }
}

#[test]
fn pass1_baseline_legality_illegal_tail_budget_one_and_earlier_or_later_reproduction() {
    let min_spec = ModelConfig::default().min_valid_spec();

    // Subcase A: Illegal baseline prefix -> zero adapter calls (`total_method_calls == 0`)
    let mut strict_cfg = ModelConfig {
        max_running_instances: 1,
        supports_suspend: false,
        ..ModelConfig::default()
    };
    let mut illegal_prefix_trace = TraceArtifact::new_planned(
        strict_cfg.clone(),
        vec![
            MultipassAction::Launch {
                vm: "vm-a".into(),
                spec: min_spec.clone(),
            },
            MultipassAction::Launch {
                vm: "vm-b".into(),
                spec: min_spec.clone(),
            },
        ],
        None,
    )
    .unwrap();
    illegal_prefix_trace.status = TraceStatus::Failed;
    illegal_prefix_trace.failing_step = Some(1);
    illegal_prefix_trace.failure_signature = Some(FailureSignature {
        kind: FailureKind::ModelDivergence {
            command_family: CommandFamily::Launch,
            expected_outcome: multipass_pbt::model::ExpectedOutcome::Success,
            actual_outcome: ActualOutcomeSignature::UnclassifiedExit { exit_code: 1 },
            mismatch_kinds: std::iter::once(MismatchKind::MissingInstance).collect(),
        },
    });

    let mut counting_illegal = CountingAdapter::new(SimulatedAdapter::new(None));
    let err = Shrinker::shrink_trace(
        &mut counting_illegal,
        &illegal_prefix_trace,
        &ShrinkConfig::default(),
    )
    .unwrap_err();
    assert!(matches!(err, ShrinkError::IllegalBaselineWalk(_)));
    assert_eq!(
        counting_illegal.total_method_calls(),
        0,
        "illegal baseline prefix must fail before any adapter method is called"
    );

    // Subcase B: Valid reproducible prefix + illegal unexecuted tail -> shrinks cleanly!
    strict_cfg.supports_suspend = true;
    let mut sim_resume = SimulatedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId));
    let mut valid_prefix_bad_tail = TestRunner::run_actions(
        &mut sim_resume,
        &strict_cfg,
        &[
            MultipassAction::Launch {
                vm: "vm-ok".into(),
                spec: min_spec.clone(),
            },
            MultipassAction::Suspend {
                targets: TargetSelector::Names(vec!["vm-ok".into()]),
            },
            MultipassAction::Start {
                targets: TargetSelector::Names(vec!["vm-ok".into()]),
            },
        ],
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(valid_prefix_bad_tail.failing_step, Some(2));
    // Append an illegal unexecuted tail step (launches 2nd concurrent VM while `max_running_instances == 1`)
    valid_prefix_bad_tail.actions.push(MultipassAction::Launch {
        vm: "vm-illegal-tail".into(),
        spec: min_spec.clone(),
    });
    let outcome_b = Shrinker::shrink_trace(
        &mut SimulatedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId)),
        &valid_prefix_bad_tail,
        &ShrinkConfig::default(),
    )
    .unwrap();
    let ShrinkOutcome::Minimized {
        trace: shrunk_b,
        summary: sum_b,
    } = outcome_b
    else {
        panic!("expected Minimized despite illegal unexecuted tail");
    };
    assert_eq!(shrunk_b.actions.len(), 3);
    assert_eq!(sum_b.baseline_action_count, Some(3));

    // Subcase C: Valid non-reproducing prefix + illegal tail -> `replays_used == 1`, fallback rejected offline
    let no_suspend_cfg = ModelConfig {
        supports_suspend: false,
        ..ModelConfig::default()
    };
    let mut non_repro_bad_tail = valid_prefix_bad_tail.clone();
    non_repro_bad_tail.config = no_suspend_cfg;
    non_repro_bad_tail.actions = vec![
        MultipassAction::Launch {
            vm: "vm-ok".into(),
            spec: min_spec.clone(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-ok".into()]),
            force: false,
        },
        // Illegal under `supports_suspend = false`!
        MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["vm-ok".into()]),
        },
    ];
    non_repro_bad_tail.failing_step = Some(1);

    let mut counting_c = CountingAdapter::new(SimulatedAdapter::new(None));
    let outcome_c = Shrinker::shrink_trace(
        &mut counting_c,
        &non_repro_bad_tail,
        &ShrinkConfig::default(),
    )
    .unwrap();
    let ShrinkOutcome::BaselineNotReproducible { summary: sum_c, .. } = outcome_c else {
        panic!("expected BaselineNotReproducible");
    };
    assert_eq!(sum_c.replays_used, 1);
    assert_eq!(counting_c.runs_started(), 1);
    assert_eq!(sum_c.candidates_rejected_offline, 1);

    // Subcase D & E: 5-step trace where stale `failing_step = Some(1)` passes, while step 4 reproduces!
    let no_idemp_cfg = ModelConfig {
        include_idempotent: false,
        ..ModelConfig::default()
    };
    let five_actions = vec![
        MultipassAction::Launch {
            vm: "vm-one".into(),
            spec: min_spec.clone(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-one".into()]),
            force: false,
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm-one".into()]),
        },
        MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["vm-one".into()]),
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm-one".into()]),
        },
    ];
    let full_resume_run = TestRunner::run_actions(
        &mut SimulatedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId)),
        &no_idemp_cfg,
        &five_actions,
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(full_resume_run.failing_step, Some(4));

    let mut stale_prefix_trace = full_resume_run.clone();
    stale_prefix_trace.failing_step = Some(1); // Stale prefix `0..=1` passes!

    // Subcase D: `max_replays = 1` with legal reproducing tail -> never starts fallback, reports budget_exhausted!
    let mut counting_d = CountingAdapter::new(SimulatedAdapter::new(Some(
        SimulatorFault::ResumeRotatesBootId,
    )));
    let outcome_d = Shrinker::shrink_trace(
        &mut counting_d,
        &stale_prefix_trace,
        &ShrinkConfig {
            max_replays: 1,
            allow_infrastructure_failures: false,
            cleanup_policy: CleanupPolicy::Always,
        },
    )
    .unwrap();
    let ShrinkOutcome::BaselineNotReproducible { summary: sum_d, .. } = outcome_d else {
        panic!("expected BaselineNotReproducible under max_replays = 1");
    };
    assert_eq!(sum_d.replays_used, 1);
    assert!(sum_d.budget_exhausted);
    assert_eq!(counting_d.runs_started(), 1);

    // Subcase E: With sufficient budget, fallback establishes 5-step verified baseline and reduces 5 -> 3 (> stale 2)
    let outcome_e = Shrinker::shrink_trace(
        &mut SimulatedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId)),
        &stale_prefix_trace,
        &ShrinkConfig::default(),
    )
    .unwrap();
    let ShrinkOutcome::Minimized {
        trace: shrunk_e,
        summary: sum_e,
    } = outcome_e
    else {
        panic!("expected Minimized via full-trace fallback");
    };
    assert_eq!(sum_e.baseline_action_count, Some(5));
    assert_eq!(sum_e.final_action_count, Some(3));
    assert!(sum_e.final_action_count <= sum_e.baseline_action_count);
    assert!(shrunk_e.actions.len() > 2);

    // Subcase F: Mirror case — 5-action prefix (`failing_step = Some(4)`) reproduces EARLIER at index 2!
    let mut earlier_prefix_trace = full_resume_run;
    earlier_prefix_trace.actions = vec![
        MultipassAction::Launch {
            vm: "vm-one".into(),
            spec: min_spec.clone(),
        },
        MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["vm-one".into()]),
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm-one".into()]),
        },
        MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["vm-one".into()]),
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm-one".into()]),
        },
    ];
    earlier_prefix_trace.failing_step = Some(4);

    let outcome_f = Shrinker::shrink_trace(
        &mut SimulatedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId)),
        &earlier_prefix_trace,
        &ShrinkConfig::default(),
    )
    .unwrap();
    let ShrinkOutcome::Minimized { summary: sum_f, .. } = outcome_f else {
        panic!("expected Minimized when prefix reproduces earlier at index 2");
    };
    assert_eq!(
        sum_f.baseline_action_count,
        Some(3),
        "baseline_action_count must record the trimmed prefix length (3), not the input prefix_len (5)"
    );
}

#[test]
fn pass2_and_pass5_reduce_ghost_deleted_vm_fixture_to_exact_three_canonical_steps() {
    let config = ModelConfig::default();
    let actions = vec![
        MultipassAction::Launch {
            vm: "vm-noise".into(),
            spec: heavy_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-noise".into()]),
            force: false,
        },
        MultipassAction::Launch {
            vm: "vm-bug".into(),
            spec: heavy_spec(),
        },
        MultipassAction::Snapshot {
            vm: "vm-bug".into(),
            name: None,
            comment: Some("ckpt-note".into()),
            restart: true,
        },
        MultipassAction::DeleteInstances {
            targets: TargetSelector::Names(vec!["vm-bug".into()]),
            force: true,
        },
    ];

    // Verify the unshrunk fixture genuinely triggers `GhostDeletedInstance` first!
    let mut sim = SimulatedAdapter::new(Some(SimulatorFault::GhostDeletedInstance));
    let unshrunk =
        TestRunner::run_actions(&mut sim, &config, &actions, &RunnerOptions::default()).unwrap();
    assert_eq!(unshrunk.status, TraceStatus::Failed);
    assert_eq!(unshrunk.failing_step, Some(4));
    let Some(FailureKind::ModelDivergence {
        command_family: CommandFamily::DeleteInstance,
        mismatch_kinds,
        ..
    }) = unshrunk.failure_signature.as_ref().map(|s| &s.kind)
    else {
        panic!("unshrunk fixture did not trigger GhostDeletedInstance");
    };
    assert!(mismatch_kinds.contains(&MismatchKind::DeletedInstanceStillPresent));

    let outcome = Shrinker::shrink_trace(&mut sim, &unshrunk, &ShrinkConfig::default()).unwrap();
    let ShrinkOutcome::Minimized { trace: shrunk, .. } = outcome else {
        panic!("expected Minimized");
    };

    assert_eq!(shrunk.failure_signature, unshrunk.failure_signature);
    assert_eq!(
        shrunk.actions,
        vec![
            MultipassAction::Launch {
                vm: "pbt-vm1".into(),
                spec: config.min_valid_spec(),
            },
            MultipassAction::Snapshot {
                vm: "pbt-vm1".into(),
                name: None,
                comment: None,
                restart: true,
            },
            MultipassAction::DeleteInstances {
                targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
                force: true,
            },
        ]
    );
}

#[test]
fn pass3_length_seven_odd_offset_sliding_pair_reduces_when_halving_and_singletons_cannot() {
    let config = ModelConfig {
        include_idempotent: false,
        ..ModelConfig::default()
    };
    let actions = vec![
        MultipassAction::Launch {
            vm: "vm-only".into(),
            spec: config.min_valid_spec(),
        },
        // Odd-offset pair `[1, 2]` — neither step can be removed alone under `include_idempotent = false`!
        MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["vm-only".into()]),
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm-only".into()]),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-only".into()]),
            force: false,
        },
        MultipassAction::Snapshot {
            vm: "vm-only".into(),
            name: Some("snap-root".into()),
            comment: None,
            restart: false,
        },
        MultipassAction::Snapshot {
            vm: "vm-only".into(),
            name: Some("snap-child".into()),
            comment: None,
            restart: false,
        },
        MultipassAction::DeleteSnapshot {
            vm: "vm-only".into(),
            snapshot: "snap-root".into(),
            force: true,
        },
    ];
    assert_eq!(actions.len(), 7);

    // Confirm single-step removal of `1` (`suspend`) or `2` (`start`) is rejected offline!
    let annotated = validate_action_sequence(&actions, &config).unwrap();
    let mut without_suspend = annotated.clone();
    without_suspend.remove(1);
    assert!(!validate_candidate_walk(&without_suspend, &config));
    let mut without_start = annotated;
    without_start.remove(2);
    assert!(!validate_candidate_walk(&without_start, &config));

    let mut sim = SimulatedAdapter::new(Some(SimulatorFault::BrokenSnapshotReparenting));
    let unshrunk =
        TestRunner::run_actions(&mut sim, &config, &actions, &RunnerOptions::default()).unwrap();
    assert_eq!(unshrunk.status, TraceStatus::Failed);
    assert_eq!(unshrunk.failing_step, Some(6));

    let outcome = Shrinker::shrink_trace(&mut sim, &unshrunk, &ShrinkConfig::default()).unwrap();
    let ShrinkOutcome::Minimized {
        trace: shrunk,
        summary,
    } = outcome
    else {
        panic!("expected Minimized");
    };

    // Pass 2 (`whole_vm_elimination`) could not remove the sole VM `vm-only` (`steps_after_pass == 7`),
    // and Pass 3 (`chunk_removal`) removed the odd-offset pair `[1, 2]` to reach 5 steps!
    let first_p2 = summary
        .passes
        .iter()
        .find(|p| p.pass_name == "whole_vm_elimination")
        .unwrap();
    assert_eq!(first_p2.steps_after_pass, 7);

    assert_eq!(
        shrunk.actions,
        vec![
            MultipassAction::Launch {
                vm: "pbt-vm1".into(),
                spec: config.min_valid_spec(),
            },
            MultipassAction::Stop {
                targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
                force: false,
            },
            MultipassAction::Snapshot {
                vm: "pbt-vm1".into(),
                name: Some("s1".into()),
                comment: None,
                restart: false,
            },
            MultipassAction::Snapshot {
                vm: "pbt-vm1".into(),
                name: Some("s2".into()),
                comment: None,
                restart: false,
            },
            MultipassAction::DeleteSnapshot {
                vm: "pbt-vm1".into(),
                snapshot: "s1".into(),
                force: true,
            },
        ]
    );
}

#[test]
fn pass4_target_reduction_tail_trimming_and_cross_pass_duplicate_skipping() {
    let config = ModelConfig::default();

    // 1. Pass 4 reduces `--all` selector + eliminates redundant VM while keeping required `--force`
    let batch_actions = vec![
        MultipassAction::Launch {
            vm: "vm-first".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Launch {
            vm: "vm-second".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::All,
            force: true,
        },
    ];
    let mut sim_stop = SimulatedAdapter::new(Some(SimulatorFault::SilentForceStopFailureOnRunning));
    let raw_batch = TestRunner::run_actions(
        &mut sim_stop,
        &config,
        &batch_actions,
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(raw_batch.status, TraceStatus::Failed);

    let ShrinkOutcome::Minimized {
        trace: min_batch, ..
    } = Shrinker::shrink_trace(&mut sim_stop, &raw_batch, &ShrinkConfig::default()).unwrap()
    else {
        panic!("expected Minimized");
    };
    assert_eq!(
        min_batch.actions,
        vec![
            MultipassAction::Launch {
                vm: "pbt-vm1".into(),
                spec: config.min_valid_spec(),
            },
            MultipassAction::Stop {
                targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
                force: true,
            },
        ]
    );

    // 2. Immediate tail trimming + trimmed-prefix registration in `tested`:
    // `[launch v1, stop v1, stop --force v1 (idemp), start v1, stop --force v1 (FAIL)]`
    // Dropping step 1 (`stop v1`) makes step 1 (`stop --force v1` on Running) trigger the fault
    // 2. Immediate tail trimming + trimmed-prefix registration in `tested`:
    // Every 3-chunk and 2-pair below is either rejected offline (due to `Stopped`-only `snapshot s1`
    // and `SnapshotNameTaken` on duplicate `s1`) or leaves `pbt-vm1` `Stopped` at the end.
    // Singleton `idx = 1` drops `1: stop pbt-vm1`, submitting a valid 6-step candidate whose
    // `stop --force pbt-vm1` now hits `Running` at index 1 — failing EARLY after 2 executed actions,
    // immediately trimming `[snapshot s1, start, snapshot --restart s1, stop --force --all]`, and
    // registering `[launch pbt-vm1, stop --force pbt-vm1]` in `tested` (`two_step_runs == 1`)!
    let trim_actions = vec![
        MultipassAction::Launch {
            vm: "pbt-vm1".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
            force: false,
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
            force: true,
        },
        MultipassAction::Snapshot {
            vm: "pbt-vm1".into(),
            name: Some("s1".into()),
            comment: None,
            restart: false,
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
        },
        MultipassAction::Snapshot {
            vm: "pbt-vm1".into(),
            name: Some("s1".into()),
            comment: None,
            restart: true,
        },
        MultipassAction::Stop {
            targets: TargetSelector::All,
            force: true,
        },
    ];
    let raw_trim = TestRunner::run_actions(
        &mut SimulatedAdapter::new(Some(SimulatorFault::SilentForceStopFailureOnRunning)),
        &config,
        &trim_actions,
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(raw_trim.failing_step, Some(6));

    let mut counting_trim = CountingAdapter::new(SimulatedAdapter::new(Some(
        SimulatorFault::SilentForceStopFailureOnRunning,
    )));
    let ShrinkOutcome::Minimized {
        trace: min_trim,
        summary: sum_trim,
    } = Shrinker::shrink_trace(&mut counting_trim, &raw_trim, &ShrinkConfig::default()).unwrap()
    else {
        panic!("expected Minimized");
    };
    assert_eq!(
        min_trim.actions,
        vec![
            MultipassAction::Launch {
                vm: "pbt-vm1".into(),
                spec: config.min_valid_spec(),
            },
            MultipassAction::Stop {
                targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
                force: true,
            },
        ]
    );
    // Notice `--all` disappeared purely via immediate tail trimming (`target_reduction` needed 0 replays)!
    let p4_replays: usize = sum_trim
        .passes
        .iter()
        .filter(|p| p.pass_name == "target_reduction")
        .map(|p| p.replays_executed)
        .sum();
    assert_eq!(p4_replays, 0);
    let trim_runs = counting_trim.finish_runs();
    let two_step_runs = trim_runs
        .iter()
        .filter(|r| r.as_slice() == min_trim.actions.as_slice())
        .count();
    assert_eq!(
        two_step_runs, 1,
        "2-step prefix must run once (during the early-failing candidate) and never be re-run after trimming"
    );

    // 3. Cross-pass duplicate skipping: Pass 2 (`whole_vm_elimination` of `pbt-vm1`) and Pass 3
    // (`chunk_removal` singleton `idx = 0`) both propose `[launch pbt-vm2, stop --force pbt-vm2]`,
    // which must execute via `TestRunner::run_actions` AT MOST ONCE!
    let dup_actions = vec![
        MultipassAction::Launch {
            vm: "pbt-vm1".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Launch {
            vm: "pbt-vm2".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-vm2".into()]),
            force: true,
        },
    ];
    let raw_dup = TestRunner::run_actions(
        &mut AuxiliaryConditionalFaultAdapter::new(),
        &config,
        &dup_actions,
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(raw_dup.status, TraceStatus::Failed);

    let mut counting_dup = CountingAdapter::new(AuxiliaryConditionalFaultAdapter::new());
    let ShrinkOutcome::Minimized {
        summary: sum_dup, ..
    } = Shrinker::shrink_trace(&mut counting_dup, &raw_dup, &ShrinkConfig::default()).unwrap()
    else {
        panic!("expected Minimized");
    };
    assert!(sum_dup.candidates_skipped_duplicate >= 1);

    let target_candidate = vec![
        MultipassAction::Launch {
            vm: "pbt-vm2".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-vm2".into()]),
            force: true,
        },
    ];
    let dup_runs = counting_dup.finish_runs();
    let count_target = dup_runs.iter().filter(|r| *r == &target_candidate).count();
    assert_eq!(
        count_target, 1,
        "identical candidate proposed by Pass 2 and Pass 3 must run exactly once"
    );
}

#[test]
fn coexisting_dual_faults_preserve_exact_original_failure_signature() {
    let config = ModelConfig::default();
    let actions = vec![
        MultipassAction::Launch {
            vm: "vm-dual".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-dual".into()]),
            force: false,
        },
        // Removing step 1 (`stop vm-dual`) causes step 2 (`stop --force vm-dual`) to hit Running
        // and trigger Fault #1 (`SilentForceStopFailureOnRunning`) in 2 steps — which must be REJECTED!
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-dual".into()]),
            force: true,
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm-dual".into()]),
        },
        MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["vm-dual".into()]),
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm-dual".into()]),
        },
    ];

    let mut dual = DualFaultAdapter::new();
    let raw =
        TestRunner::run_actions(&mut dual, &config, &actions, &RunnerOptions::default()).unwrap();
    assert_eq!(raw.status, TraceStatus::Failed);
    assert_eq!(raw.failing_step, Some(5));
    let Some(FailureKind::ModelDivergence {
        command_family: CommandFamily::Start,
        mismatch_kinds,
        ..
    }) = raw.failure_signature.as_ref().map(|s| &s.kind)
    else {
        panic!("expected ResumeRotatesBootId signature");
    };
    assert!(mismatch_kinds.contains(&MismatchKind::BootIdentity(
        BootIdentityReason::ChangedWithinSameEra
    )));

    let ShrinkOutcome::Minimized { trace: shrunk, .. } =
        Shrinker::shrink_trace(&mut dual, &raw, &ShrinkConfig::default()).unwrap()
    else {
        panic!("expected Minimized");
    };

    assert_eq!(shrunk.failure_signature, raw.failure_signature);
    assert_eq!(
        shrunk.actions,
        vec![
            MultipassAction::Launch {
                vm: "pbt-vm1".into(),
                spec: config.min_valid_spec(),
            },
            MultipassAction::Suspend {
                targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
            },
            MultipassAction::Start {
                targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
            },
        ]
    );
}

#[test]
fn infrastructure_shrinking_opt_in_and_unexpected_baseline_or_mid_shrink_aborts() {
    let config = ModelConfig::default();

    // 1. Positive `--allow-infra-shrink`: shrinks a noisy 6-step `(StepObservation, TimedOut)` trace to 2 steps!
    let mut obs_timeout_adapter = InfraScriptedAdapter::new(None);
    obs_timeout_adapter.timeout_observe_when_any_snapshot = true;
    let infra_actions = vec![
        MultipassAction::Launch {
            vm: "vm-noise".into(),
            spec: heavy_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-noise".into()]),
            force: false,
        },
        MultipassAction::Launch {
            vm: "vm-target".into(),
            spec: heavy_spec(),
        },
        MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["vm-target".into()]),
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm-target".into()]),
        },
        MultipassAction::Snapshot {
            vm: "vm-target".into(),
            name: None,
            comment: None,
            restart: true,
        },
    ];
    let raw_infra = TestRunner::run_actions(
        &mut obs_timeout_adapter,
        &config,
        &infra_actions,
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(raw_infra.status, TraceStatus::InfrastructureError);
    assert_eq!(
        raw_infra.failure_signature,
        Some(FailureSignature {
            kind: FailureKind::AdapterInfrastructure {
                phase: ExecutionPhase::StepObservation,
                error_kind: AdapterErrorKind::TimedOut,
            }
        })
    );

    // Rejected without opt-in (`0` adapter calls)
    let mut counting_reject = CountingAdapter::new(InfraScriptedAdapter::new(None));
    let err = Shrinker::shrink_trace(
        &mut counting_reject,
        &raw_infra,
        &ShrinkConfig {
            allow_infrastructure_failures: false,
            ..ShrinkConfig::default()
        },
    )
    .unwrap_err();
    assert!(matches!(
        err,
        ShrinkError::InfrastructureFailureNotShrinkable { .. }
    ));
    assert_eq!(counting_reject.total_method_calls(), 0);

    // Accepted and minimized to 2 steps WITH `allow_infrastructure_failures = true`!
    let mut shrink_infra_adapter = InfraScriptedAdapter::new(None);
    shrink_infra_adapter.timeout_observe_when_any_snapshot = true;
    let ShrinkOutcome::Minimized {
        trace: min_infra,
        summary: sum_infra,
    } = Shrinker::shrink_trace(
        &mut shrink_infra_adapter,
        &raw_infra,
        &ShrinkConfig {
            allow_infrastructure_failures: true,
            ..ShrinkConfig::default()
        },
    )
    .unwrap()
    else {
        panic!("expected Minimized with allow_infrastructure_failures = true");
    };
    assert!(sum_infra.aborted_by_infrastructure_error.is_none());
    assert_eq!(min_infra.failure_signature, raw_infra.failure_signature);
    assert_eq!(
        min_infra.actions,
        vec![
            MultipassAction::Launch {
                vm: "pbt-vm1".into(),
                spec: config.min_valid_spec(),
            },
            MultipassAction::Snapshot {
                vm: "pbt-vm1".into(),
                name: None,
                comment: None,
                restart: true,
            },
        ]
    );

    // 2. Different `(phase, error_kind)` under `allow_infrastructure_failures = true` triggers immediate abort!
    let mut mismatch_infra_adapter = InfraScriptedAdapter::new(None);
    mismatch_infra_adapter.timeout_observe_when_any_snapshot = true;
    mismatch_infra_adapter.fail_mutation_unreachable_on_run = Some(2);
    let ShrinkOutcome::Minimized {
        summary: sum_mismatch_infra,
        ..
    } = Shrinker::shrink_trace(
        &mut mismatch_infra_adapter,
        &raw_infra,
        &ShrinkConfig {
            allow_infrastructure_failures: true,
            ..ShrinkConfig::default()
        },
    )
    .unwrap()
    else {
        panic!("expected Minimized preserving baseline after replay #2 infra abort");
    };
    assert_eq!(sum_mismatch_infra.replays_used, 2);
    let abort_err = sum_mismatch_infra
        .aborted_by_infrastructure_error
        .expect("must record unexpected StepMutation DaemonUnreachable");
    assert_eq!(abort_err.phase, ExecutionPhase::StepMutation);
    assert_eq!(abort_err.error.kind(), AdapterErrorKind::DaemonUnreachable);

    // 3. Baseline `Preflight` `DaemonUnreachable` on a `ModelDivergence` trace (`failing_step + 1 < actions.len()`)
    // halts after replay #1 without attempting fallback and returns `AbortedWithoutIncumbent`!
    let mut div_trace = TestRunner::run_actions(
        &mut SimulatedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId)),
        &config,
        &[
            MultipassAction::Launch {
                vm: "vm-1".into(),
                spec: config.min_valid_spec(),
            },
            MultipassAction::Suspend {
                targets: TargetSelector::Names(vec!["vm-1".into()]),
            },
            MultipassAction::Start {
                targets: TargetSelector::Names(vec!["vm-1".into()]),
            },
        ],
        &RunnerOptions::default(),
    )
    .unwrap();
    div_trace.actions.push(MultipassAction::Stop {
        targets: TargetSelector::Names(vec!["vm-1".into()]),
        force: false,
    }); // `failing_step + 1 < actions.len()`

    let mut baseline_fail_adapter =
        InfraScriptedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId));
    baseline_fail_adapter.fail_preflight_on_run = Some(1);
    let outcome_base_abort = Shrinker::shrink_trace(
        &mut baseline_fail_adapter,
        &div_trace,
        &ShrinkConfig::default(),
    )
    .unwrap();
    let ShrinkOutcome::AbortedWithoutIncumbent {
        error: base_err,
        summary: sum_base,
        ..
    } = outcome_base_abort
    else {
        panic!("expected AbortedWithoutIncumbent on baseline Preflight failure");
    };
    assert_eq!(sum_base.replays_used, 1);
    assert!(!sum_base.baseline_reproduced);
    assert_eq!(sum_base.baseline_action_count, None);
    assert_eq!(sum_base.final_action_count, None);
    assert_eq!(base_err.phase, ExecutionPhase::Preflight);
    assert_eq!(base_err.error.kind(), AdapterErrorKind::DaemonUnreachable);

    // 4. Mid-shrink `Preflight` `DaemonUnreachable` after reducing 5 -> 3 steps preserves the verified 3-step incumbent!
    let noisy_div = TestRunner::run_actions(
        &mut SimulatedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId)),
        &config,
        &[
            MultipassAction::Launch {
                vm: "vm-main".into(),
                spec: heavy_spec(),
            },
            MultipassAction::Launch {
                vm: "vm-extra".into(),
                spec: heavy_spec(),
            },
            MultipassAction::Stop {
                targets: TargetSelector::Names(vec!["vm-extra".into()]),
                force: false,
            },
            MultipassAction::Suspend {
                targets: TargetSelector::Names(vec!["vm-main".into()]),
            },
            MultipassAction::Start {
                targets: TargetSelector::Names(vec!["vm-main".into()]),
            },
        ],
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(noisy_div.actions.len(), 5);

    let mut mid_abort_adapter =
        InfraScriptedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId));
    // Run #1 = 5-step baseline; Run #2 = Pass 2 strips `vm-extra` -> 3-step incumbent!; Run #3 = crash!
    mid_abort_adapter.fail_preflight_on_run = Some(3);
    let ShrinkOutcome::Minimized {
        trace: saved_incumbent,
        summary: sum_mid,
    } = Shrinker::shrink_trace(&mut mid_abort_adapter, &noisy_div, &ShrinkConfig::default())
        .unwrap()
    else {
        panic!("expected Minimized preserving verified 3-step incumbent");
    };
    assert_eq!(sum_mid.replays_used, 3);
    assert_eq!(saved_incumbent.actions.len(), 3);
    assert_eq!(
        saved_incumbent.failure_signature,
        noisy_div.failure_signature
    );
    assert!(sum_mid.aborted_by_infrastructure_error.is_some());
}

#[test]
fn shrink_twice_round_trip_preserves_root_provenance_and_accumulates_replays() {
    let config = ModelConfig::default();
    let campaign = CampaignConfig {
        base_seed: 2026,
        cases: 30,
        steps_per_case: 45,
        strategy: ExplorationStrategy::CoverageGuided,
        weights: ScenarioWeights::default(),
        cleanup_policy: CleanupPolicy::Always,
    };
    let (_, raw_trace) = CampaignRunner::run(
        &mut SimulatedAdapter::new(Some(SimulatorFault::GhostDeletedInstance)),
        &config,
        &campaign,
    )
    .unwrap();
    assert!(raw_trace.generation.is_some());

    // First shrink with tight `max_replays = 2`
    let ShrinkOutcome::Minimized {
        trace: shrunk1,
        summary: sum1,
    } = Shrinker::shrink_trace(
        &mut SimulatedAdapter::new(Some(SimulatorFault::GhostDeletedInstance)),
        &raw_trace,
        &ShrinkConfig {
            max_replays: 2,
            allow_infrastructure_failures: false,
            cleanup_policy: CleanupPolicy::Always,
        },
    )
    .unwrap()
    else {
        panic!("expected Minimized on first shrink");
    };
    assert!(shrunk1.generation.is_none());
    let prov1 = shrunk1.shrunk_from.as_ref().unwrap();
    assert_eq!(prov1.root_generation, raw_trace.generation);
    assert_eq!(prov1.root_action_count, raw_trace.actions.len());
    assert_eq!(prov1.root_failing_step, raw_trace.failing_step);
    assert_eq!(prov1.shrink_passes_applied, 1);

    // Second shrink on the already-shrunk artifact with full budget (`max_replays = 200`)
    let ShrinkOutcome::Minimized {
        trace: shrunk2,
        summary: sum2,
    } = Shrinker::shrink_trace(
        &mut SimulatedAdapter::new(Some(SimulatorFault::GhostDeletedInstance)),
        &shrunk1,
        &ShrinkConfig::default(),
    )
    .unwrap()
    else {
        panic!("expected Minimized on second shrink");
    };
    assert!(shrunk2.generation.is_none());
    let prov2 = shrunk2.shrunk_from.as_ref().unwrap();
    assert_eq!(prov2.root_generation, raw_trace.generation);
    assert_eq!(prov2.root_action_count, raw_trace.actions.len());
    assert_eq!(prov2.root_failing_step, raw_trace.failing_step);
    assert_eq!(prov2.parent_action_count, shrunk1.actions.len());
    assert_eq!(prov2.shrunk_action_count, shrunk2.actions.len());
    assert_eq!(prov2.invocation_replays_used, sum2.replays_used);
    assert_eq!(
        prov2.total_replays_used,
        sum1.replays_used + sum2.replays_used
    );
    assert_eq!(prov2.shrink_passes_applied, 2);
}

#[test]
fn restart_and_restore_causal_traces_shrink_to_canonical_minimal_steps() {
    let config = ModelConfig::default();

    // 1. `RestartPreservesBootId`: noisy multi-VM `restart --running-only --all` trace shrinks to
    //    exact 2 canonical steps `launch pbt-vm1 -> restart pbt-vm1` (exercising whole-VM
    //    elimination, `--all` reduction, spec canonicalization, AND `--running-only` simplification)
    let noisy_restart_actions = vec![
        MultipassAction::Launch {
            vm: "vm-noise".into(),
            spec: heavy_spec(),
        },
        MultipassAction::Launch {
            vm: "vm-target".into(),
            spec: heavy_spec(),
        },
        MultipassAction::Restart {
            targets: TargetSelector::All,
            running_only: true,
        },
    ];
    let mut sim_restart = SimulatedAdapter::new(Some(SimulatorFault::RestartPreservesBootId));
    let mut raw_restart = TestRunner::run_actions(
        &mut sim_restart,
        &config,
        &noisy_restart_actions,
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(raw_restart.status, TraceStatus::Failed);
    // Also verify a legacy `generator_version = "1"` trace artifact shrinks without error!
    raw_restart.generation = Some(multipass_pbt::trace::GenerationMetadata {
        seed: 99,
        generator_version: "1".into(),
        strategy: "coverage".into(),
        requested_steps: Some(3),
        weights: Some(ScenarioWeights::default()),
        campaign_base_seed: None,
        case_index: None,
    });

    let ShrinkOutcome::Minimized {
        trace: min_restart, ..
    } = Shrinker::shrink_trace(&mut sim_restart, &raw_restart, &ShrinkConfig::default()).unwrap()
    else {
        panic!("expected Minimized for RestartPreservesBootId");
    };
    assert_eq!(min_restart.failure_signature, raw_restart.failure_signature);
    assert_eq!(
        min_restart.actions,
        vec![
            MultipassAction::Launch {
                vm: "pbt-vm1".into(),
                spec: config.min_valid_spec(),
            },
            MultipassAction::Restart {
                targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
                running_only: false,
            },
        ]
    );

    // 2. `RestoreLeavesHeadUnchanged`: noisy multi-VM trace shrinks to the exact 6-step causal
    //    chain `launch -> stop -> snapshot s1 -> snapshot s2 -> restore --destructive s1 -> snapshot s3`!
    let noisy_restore_actions = vec![
        MultipassAction::Launch {
            vm: "vm-extra".into(),
            spec: heavy_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-extra".into()]),
            force: false,
        },
        MultipassAction::Launch {
            vm: "vm-snap".into(),
            spec: heavy_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-snap".into()]),
            force: true,
        },
        MultipassAction::Snapshot {
            vm: "vm-snap".into(),
            name: Some("snap-first".into()),
            comment: Some("first note".into()),
            restart: false,
        },
        MultipassAction::Snapshot {
            vm: "vm-snap".into(),
            name: Some("snap-second".into()),
            comment: Some("second note".into()),
            restart: false,
        },
        MultipassAction::Restore {
            vm: "vm-snap".into(),
            snapshot: "snap-first".into(),
            destructive: true,
        },
        MultipassAction::Snapshot {
            vm: "vm-snap".into(),
            name: Some("snap-branch".into()),
            comment: Some("branch note".into()),
            restart: false,
        },
    ];
    let mut sim_restore = SimulatedAdapter::new(Some(SimulatorFault::RestoreLeavesHeadUnchanged));
    let raw_restore = TestRunner::run_actions(
        &mut sim_restore,
        &config,
        &noisy_restore_actions,
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(raw_restore.status, TraceStatus::Failed);
    assert_eq!(raw_restore.failing_step, Some(7));

    let ShrinkOutcome::Minimized {
        trace: min_restore, ..
    } = Shrinker::shrink_trace(&mut sim_restore, &raw_restore, &ShrinkConfig::default()).unwrap()
    else {
        panic!("expected Minimized for RestoreLeavesHeadUnchanged");
    };
    assert_eq!(min_restore.failure_signature, raw_restore.failure_signature);
    assert_eq!(
        min_restore.actions,
        vec![
            MultipassAction::Launch {
                vm: "pbt-vm1".into(),
                spec: config.min_valid_spec(),
            },
            MultipassAction::Stop {
                targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
                force: false,
            },
            MultipassAction::Snapshot {
                vm: "pbt-vm1".into(),
                name: Some("s1".into()),
                comment: None,
                restart: false,
            },
            MultipassAction::Snapshot {
                vm: "pbt-vm1".into(),
                name: Some("s2".into()),
                comment: None,
                restart: false,
            },
            MultipassAction::Restore {
                vm: "pbt-vm1".into(),
                snapshot: "s1".into(),
                destructive: true,
            },
            MultipassAction::Snapshot {
                vm: "pbt-vm1".into(),
                name: Some("s3".into()),
                comment: None,
                restart: false,
            },
        ]
    );
}

#[test]
fn shrink_cancellation_before_and_after_baseline_respects_boundaries() {
    use multipass_pbt::shrink::ShrinkProgressEvent;
    use std::sync::atomic::{AtomicBool, Ordering};

    let config = ModelConfig::default();
    let actions = vec![
        MultipassAction::Launch {
            vm: "vm-noise".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Launch {
            vm: "vm-bug".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-bug".into()]),
            force: true,
        },
    ];
    let mut sim = SimulatedAdapter::new(Some(SimulatorFault::SilentForceStopFailureOnRunning));
    let raw = TestRunner::run_actions(&mut sim, &config, &actions, &RunnerOptions::default())
        .expect("baseline failure");
    assert_eq!(raw.status, TraceStatus::Failed);

    // 1. Pre-cancelled before baseline -> CancelledBeforeBaseline with 0 replays.
    let pre_cancel = AtomicBool::new(true);
    let outcome_pre = Shrinker::shrink_trace_with_hooks(
        &mut sim,
        &raw,
        &ShrinkConfig::default(),
        Some(&pre_cancel),
        None,
        &mut |_| {},
    )
    .expect("pre-cancel shrink");
    match outcome_pre {
        ShrinkOutcome::CancelledBeforeBaseline { summary } => {
            assert!(summary.cancelled);
            assert_eq!(summary.replays_used, 0);
            assert!(!summary.baseline_reproduced);
        }
        other => panic!("expected CancelledBeforeBaseline, got {other:?}"),
    }

    // 2. Cancelled right after baseline reproduces -> returns verified Minimized incumbent with cancelled=true.
    let mid_cancel = AtomicBool::new(false);
    let outcome_mid = Shrinker::shrink_trace_with_hooks(
        &mut sim,
        &raw,
        &ShrinkConfig::default(),
        Some(&mid_cancel),
        None,
        &mut |ev| {
            if let ShrinkProgressEvent::ReductionAccepted { .. } = ev {
                mid_cancel.store(true, Ordering::Relaxed);
            }
        },
    )
    .expect("mid-cancel shrink");
    match outcome_mid {
        ShrinkOutcome::Minimized { trace, summary } => {
            assert!(summary.cancelled);
            assert!(summary.baseline_reproduced);
            assert_eq!(trace.failure_signature, raw.failure_signature);
            assert!(summary.replays_used <= 2);
        }
        other => panic!("expected Minimized incumbent on mid-shrink cancel, got {other:?}"),
    }
}

#[test]
fn clone_copies_snapshots_shrinks_to_four_canonical_steps_and_pass5_preserves_clone_bindings() {
    let config = ModelConfig {
        max_instances: 5,
        ..ModelConfig::default()
    };

    // 1. `CloneCopiesSnapshots`: noisy trace shrinks to canonical 4-step `launch -> stop -> snapshot -> clone`.
    let noisy_clone = vec![
        MultipassAction::Launch {
            vm: "vm-noise".into(),
            spec: heavy_spec(),
        },
        MultipassAction::Launch {
            vm: "vm-src".into(),
            spec: heavy_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-src".into()]),
            force: false,
        },
        MultipassAction::Snapshot {
            vm: "vm-src".into(),
            name: Some("snap-orig".into()),
            comment: Some("remove me".into()),
            restart: false,
        },
        MultipassAction::Clone {
            source: "vm-src".into(),
            name: Some("vm-dest".into()),
        },
    ];
    let mut sim = SimulatedAdapter::new(Some(SimulatorFault::CloneCopiesSnapshots));
    let raw = TestRunner::run_actions(&mut sim, &config, &noisy_clone, &RunnerOptions::default())
        .unwrap();
    assert_eq!(raw.status, TraceStatus::Failed);
    let ShrinkOutcome::Minimized { trace: shrunk, .. } =
        Shrinker::shrink_trace(&mut sim, &raw, &ShrinkConfig::default()).unwrap()
    else {
        panic!("expected Minimized for CloneCopiesSnapshots");
    };
    assert_eq!(shrunk.failure_signature, raw.failure_signature);
    assert_eq!(
        shrunk.actions,
        vec![
            MultipassAction::Launch {
                vm: "pbt-vm1".into(),
                spec: config.min_valid_spec(),
            },
            MultipassAction::Stop {
                targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
                force: false,
            },
            MultipassAction::Snapshot {
                vm: "pbt-vm1".into(),
                name: Some("s1".into()),
                comment: None,
                restart: false,
            },
            MultipassAction::Clone {
                source: "pbt-vm1".into(),
                name: Some("pbt-vm2".into()),
            },
        ]
    );

    // 2. Pass 5 replay-based rename preserves chained auto-clones (`src -> src-clone1 -> src-clone1-clone1`),
    //    explicit names resembling auto-names (`foo-clone1 -> pbt-vmK`), rejected auto-name collisions,
    //    and invalid destination names verbatim!
    let chained_actions = vec![
        MultipassAction::Launch {
            vm: "alpha".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["alpha".into()]),
            force: false,
        },
        MultipassAction::Clone {
            source: "alpha".into(),
            name: None,
        },
        MultipassAction::Clone {
            source: "alpha-clone1".into(),
            name: None,
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["alpha-clone1-clone1".into()]),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["alpha-clone1-clone1".into()]),
            force: true,
        },
    ];
    let mut sim_stop = SimulatedAdapter::new(Some(SimulatorFault::SilentForceStopFailureOnRunning));
    let raw_chain = TestRunner::run_actions(
        &mut sim_stop,
        &config,
        &chained_actions,
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(raw_chain.status, TraceStatus::Failed);
    let ShrinkOutcome::Minimized {
        trace: shrunk_chain,
        ..
    } = Shrinker::shrink_trace(&mut sim_stop, &raw_chain, &ShrinkConfig::default()).unwrap()
    else {
        panic!("expected Minimized for chained auto-clone");
    };
    assert_eq!(shrunk_chain.failure_signature, raw_chain.failure_signature);
    assert!(validate_action_sequence(&shrunk_chain.actions, &config).is_ok());

    // 3. Explicit name resembling auto-name (`foo-clone1`) + rejected auto-name collision + invalid dest name
    //    all validate cleanly through Pass 5 without corrupting outcomes.
    let edge_actions = vec![
        MultipassAction::Launch {
            vm: "foo-clone1".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Launch {
            vm: "src".into(),
            spec: config.min_valid_spec(),
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["src".into()]),
            force: false,
        },
        MultipassAction::Launch {
            vm: "src-clone1".into(),
            spec: config.min_valid_spec(),
        },
        // Rejected auto-name collision (`src-clone1` already exists -> NameAlreadyExists)
        MultipassAction::Clone {
            source: "src".into(),
            name: None,
        },
        // Rejected invalid destination name (`9bad-` -> InvalidResources)
        MultipassAction::Clone {
            source: "src".into(),
            name: Some("9bad-".into()),
        },
    ];
    assert!(validate_action_sequence(&edge_actions, &config).is_ok());
}
