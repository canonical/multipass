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
    AdapterError, CommandReceipt, EnvironmentMetadata, MultipassAdapter, ObservationBundle,
    SimulatedAdapter, SimulatorFault,
};
use multipass_pbt::generation::{
    BootTransitionKind, CampaignConfig, CampaignRunner, CoverageAtom, ExecutedCampaignTracker,
    ExplorationStrategy, GENERATOR_VERSION, Generator, GeneratorConfig, GeneratorError,
    PlannedCoverageTracker, ScenarioWeights, SnapshotPosition, schema_atoms, transition_atoms,
};
use multipass_pbt::model::{
    ActionSchema, BootIdentityReason, CommandFamily, ExpectedOutcome, MismatchKind, ModelConfig,
    MultipassAction, MultipassState, NameAllocator, RejectionKind, ResourceSpec, ScenarioClass,
    SingleVmTargetSchema, SnapshotTargetSchema, action_schemas, instantiate, predict,
};
use multipass_pbt::runner::{CleanupPolicy, RunnerOptions, TestRunner};
use multipass_pbt::trace::{ActualOutcomeSignature, FailureKind, TraceArtifact, TraceStatus};
use rand::{SeedableRng, rngs::StdRng};
use std::collections::BTreeMap;

fn spec() -> ResourceSpec {
    ResourceSpec {
        cpus: 2,
        memory_mib: 1024,
        disk_mib: 5120,
    }
}

fn apply_seq(mut state: MultipassState, cmds: &[&str]) -> MultipassState {
    let default_spec = spec();
    for cmd in cmds {
        let action = MultipassAction::parse_flexible(cmd, &default_spec).unwrap();
        state = predict(&state, &action).next_state;
    }
    state
}

#[test]
fn schema_atoms_matches_instantiated_transition_atoms_including_probe_collisions() {
    let config = ModelConfig::default();

    // Representative states:
    // 1) Empty s0
    let s0 = MultipassState::new();
    // 2) Rich multi-VM state across Running, Stopped (with 3-snapshot chain), Suspended, and deleted_vms
    let s_rich = apply_seq(
        MultipassState::new(),
        &[
            "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
            "stop pbt-vm1",
            "snapshot pbt-vm1 --name root",
            "snapshot pbt-vm1 --name mid",
            "snapshot pbt-vm1 --name leaf",
            "launch pbt-vm2 --cpus 1 --memory 1280M --disk 6144M",
            "suspend pbt-vm2",
            "launch pbt-vm3 --cpus 2 --memory 1024M --disk 5120M",
            "launch pbt-gone --cpus 1 --memory 768M --disk 5120M",
            "delete --force pbt-gone",
        ],
    );
    // 3) State pre-populated with `pbt-probe0`, `pbt-probe1` (deleted), and `snap-probe0`, `snap-probe1`!
    let s_probe_collision = apply_seq(
        MultipassState::new(),
        &[
            "launch pbt-probe0 --cpus 2 --memory 1024M --disk 5120M",
            "stop pbt-probe0",
            "snapshot pbt-probe0 --name snap-probe0",
            "snapshot pbt-probe0 --name snap-probe1",
            "launch pbt-probe1 --cpus 1 --memory 1024M --disk 5120M",
            "delete --force pbt-probe1",
        ],
    );

    let mut rng = StdRng::seed_from_u64(0xCAFE_BABE);
    for (label, state) in [
        ("empty_s0", &s0),
        ("rich_mixed", &s_rich),
        ("probe_collision", &s_probe_collision),
    ] {
        let schemas = action_schemas(state, &config);
        assert!(!schemas.is_empty(), "{label} must enumerate schemas");
        let mut alloc = NameAllocator::new();
        alloc.register_existing_state(state);

        for schema in &schemas {
            let predicted_by_schema = schema_atoms(schema, state, &config);
            let concrete = instantiate(schema, state, &config, &mut rng, &mut alloc);
            let pred = predict(state, &concrete);
            let actual_transition =
                transition_atoms(state, &concrete, pred.outcome, &pred.next_state);
            assert_eq!(
                predicted_by_schema, actual_transition,
                "schema_atoms != transition_atoms in fixture '{label}' for schema={schema:?}, concrete={concrete:?}"
            );
        }
    }
}

#[test]
fn coverage_guided_novelty_decay_max_bucket_aggregation_and_indirect_delete_isolation() {
    let config = ModelConfig::default();
    let state = apply_seq(
        MultipassState::new(),
        &[
            "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
            "stop pbt-vm1",
            "snapshot pbt-vm1 --name root",
            "snapshot pbt-vm1 --name mid",
            "snapshot pbt-vm1 --name leaf",
            "launch pbt-vm2 --cpus 1 --memory 1024M --disk 5120M",
            "stop pbt-vm2",
        ],
    );

    let all_schemas = action_schemas(&state, &config);
    let valid_schemas: Vec<&ActionSchema> = all_schemas
        .iter()
        .filter(|s| s.scenario_class() == ScenarioClass::Valid)
        .collect();

    let find_delete_snap = |snap_name: &str| -> &ActionSchema {
        valid_schemas
            .iter()
            .copied()
            .find(|s| {
                matches!(
                    s,
                    ActionSchema::DeleteSnapshot {
                        vm: SingleVmTargetSchema::Existing(v),
                        snapshot: SnapshotTargetSchema::Existing(sn),
                        force: true,
                        ..
                    } if v == "pbt-vm1" && sn == snap_name
                )
            })
            .expect("DeleteSnapshot schema present")
    };

    let del_root = find_delete_snap("root");
    let del_mid = find_delete_snap("mid");
    let del_leaf = find_delete_snap("leaf");

    let mut tracker = PlannedCoverageTracker::new();

    // 1. Pre-populate all 5 Valid `DeleteInstances` schemas (`vm1`, `vm2`, `[vm1, vm2]`, `[vm2, vm1]`, `--all`) 3 times each!
    let valid_del_instance_schemas: Vec<&ActionSchema> = valid_schemas
        .iter()
        .copied()
        .filter(|s| s.family() == CommandFamily::DeleteInstance)
        .collect();
    assert_eq!(valid_del_instance_schemas.len(), 5);

    let mut alloc = NameAllocator::new();
    alloc.register_existing_state(&state);
    let mut rng = StdRng::seed_from_u64(1);

    for schema in &valid_del_instance_schemas {
        let concrete = instantiate(schema, &state, &config, &mut rng, &mut alloc);
        let pred = predict(&state, &concrete);
        // Verify indirect snapshot removal via `DeleteInstances` NEVER emits `SnapshotDelete`!
        let atoms = transition_atoms(&state, &concrete, pred.outcome, &pred.next_state);
        assert!(
            !atoms
                .iter()
                .any(|a| matches!(a, CoverageAtom::SnapshotDelete { .. })),
            "DeleteInstances must never emit SnapshotDelete: {atoms:?}"
        );
        for _ in 0..3 {
            tracker.record_planned_step(
                ScenarioClass::Valid,
                &state,
                &concrete,
                pred.outcome,
                &pred.next_state,
            );
        }
    }

    // Confirm `InstanceDelete { had_snapshots: true }` was recorded, while `DeleteSnapshot(mid)` stays unseen at weight 16!
    assert!(
        tracker.atom_count(&CoverageAtom::InstanceDelete {
            had_snapshots: true
        }) >= 3
    );
    assert_eq!(
        Generator::schema_novelty_weight(del_mid, &state, &config, &tracker),
        16
    );

    // Confirm `DeleteInstance` family weight is `1` (the `max` across its 5 covered schemas, NOT the sum `5`)!
    let fam_weights = Generator::family_weights_for_class(
        &valid_schemas,
        &state,
        &config,
        ExplorationStrategy::CoverageGuided,
        &tracker,
    );
    assert_eq!(fam_weights[&CommandFamily::DeleteInstance], 1);

    // 2. Cover `DeleteSnapshot(root)` and `DeleteSnapshot(leaf)` 3 times each while leaving `mid` unseen.
    for covered_schema in [del_root, del_leaf] {
        let concrete = instantiate(covered_schema, &state, &config, &mut rng, &mut alloc);
        let pred = predict(&state, &concrete);
        for _ in 0..3 {
            tracker.record_planned_step(
                ScenarioClass::Valid,
                &state,
                &concrete,
                pred.outcome,
                &pred.next_state,
            );
        }
    }
    assert_eq!(
        Generator::schema_novelty_weight(del_root, &state, &config, &tracker),
        1
    );
    assert_eq!(
        Generator::schema_novelty_weight(del_leaf, &state, &config, &tracker),
        1
    );
    assert_eq!(
        Generator::schema_novelty_weight(del_mid, &state, &config, &tracker),
        16
    );

    // Family weight of `DeleteSnapshot` is `16` (the `max` of `[1, 16, 1]`, NOT the sum `18`)!
    let fam_weights = Generator::family_weights_for_class(
        &valid_schemas,
        &state,
        &config,
        ExplorationStrategy::CoverageGuided,
        &tracker,
    );
    assert_eq!(fam_weights[&CommandFamily::DeleteSnapshot], 16);

    // 3. Step `DeleteSnapshot(mid)` 1, 2, and 3 times -> novelty decays deterministically `16 -> 4 -> 2 -> 1`!
    let mid_action = instantiate(del_mid, &state, &config, &mut rng, &mut alloc);
    let mid_pred = predict(&state, &mid_action);
    assert!(
        transition_atoms(&state, &mid_action, mid_pred.outcome, &mid_pred.next_state).contains(
            &CoverageAtom::SnapshotDelete {
                position: SnapshotPosition::InternalWithChildren,
                was_head: false,
            }
        )
    );

    for expected_after in [4_u64, 2, 1] {
        tracker.record_planned_step(
            ScenarioClass::Valid,
            &state,
            &mid_action,
            mid_pred.outcome,
            &mid_pred.next_state,
        );
        assert_eq!(
            Generator::schema_novelty_weight(del_mid, &state, &config, &tracker),
            expected_after
        );
    }
}

#[test]
fn action_and_effect_gating_on_rejected_deletes_and_restart_snapshots() {
    let state_stopped = apply_seq(
        MultipassState::new(),
        &[
            "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
            "stop pbt-vm1",
            "snapshot pbt-vm1 --name root",
            "snapshot pbt-vm1 --name mid",
            "snapshot pbt-vm1 --name leaf",
        ],
    );

    // 1. `delete pbt-vm1.mid` WITHOUT `--force` -> `Rejected(ConfirmationUnavailable)`, NO `SnapshotDelete`!
    let no_force_snap =
        MultipassAction::parse_flexible("delete pbt-vm1.mid", &spec()).expect("valid");
    let pred = predict(&state_stopped, &no_force_snap);
    assert_eq!(
        pred.outcome,
        ExpectedOutcome::Rejected(RejectionKind::ConfirmationUnavailable)
    );
    let atoms = transition_atoms(
        &state_stopped,
        &no_force_snap,
        pred.outcome,
        &pred.next_state,
    );
    assert!(
        !atoms
            .iter()
            .any(|a| matches!(a, CoverageAtom::SnapshotDelete { .. }))
    );

    // 2. `delete pbt-vm1` WITHOUT `--force` -> `Rejected(ConfirmationUnavailable)`, NO `InstanceDelete`!
    let no_force_vm = MultipassAction::parse_flexible("delete pbt-vm1", &spec()).expect("valid");
    let pred_vm = predict(&state_stopped, &no_force_vm);
    let atoms_vm = transition_atoms(
        &state_stopped,
        &no_force_vm,
        pred_vm.outcome,
        &pred_vm.next_state,
    );
    assert!(
        !atoms_vm
            .iter()
            .any(|a| matches!(a, CoverageAtom::InstanceDelete { .. }))
    );

    // 3. `start pbt-vm1 pbt-missing` on Stopped VM -> `Rejected(MissingInstance)`, NO `ColdStartRotation`!
    let mixed_start =
        MultipassAction::parse_flexible("start pbt-vm1 pbt-missing", &spec()).expect("valid");
    let pred_start = predict(&state_stopped, &mixed_start);
    assert_eq!(
        pred_start.outcome,
        ExpectedOutcome::Rejected(RejectionKind::MissingInstance)
    );
    let atoms_start = transition_atoms(
        &state_stopped,
        &mixed_start,
        pred_start.outcome,
        &pred_start.next_state,
    );
    assert!(
        !atoms_start
            .iter()
            .any(|a| matches!(a, CoverageAtom::BootTransition(_)))
    );

    // 4. `snapshot pbt-vm1 --restart --name root` -> `Rejected(SnapshotNameTaken)` YET advances `boot_era`!
    let dup_restart =
        MultipassAction::parse_flexible("snapshot pbt-vm1 --restart --name root", &spec())
            .expect("valid");
    let pred_dup = predict(&state_stopped, &dup_restart);
    assert_eq!(
        pred_dup.outcome,
        ExpectedOutcome::Rejected(RejectionKind::SnapshotNameTaken)
    );
    let atoms_dup = transition_atoms(
        &state_stopped,
        &dup_restart,
        pred_dup.outcome,
        &pred_dup.next_state,
    );
    assert!(atoms_dup.contains(&CoverageAtom::BootTransition(
        BootTransitionKind::FailedDuplicateSnapshotRestartRotation
    )));
}

#[test]
fn fixed_state_balanced_distribution_and_u128_max_weights() {
    let config = ModelConfig::default();
    let state = apply_seq(
        MultipassState::new(),
        &[
            "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
            "snapshot pbt-vm1 --restart --name s1",
            "launch pbt-vm2 --cpus 1 --memory 1024M --disk 5120M",
            "stop pbt-vm2",
        ],
    );

    let schemas = action_schemas(&state, &config);
    let tracker = PlannedCoverageTracker::new();
    let weights = ScenarioWeights {
        valid: 70,
        idempotent: 20,
        negative: 10,
    };

    let mut rng = StdRng::seed_from_u64(4242);
    let draws = 4_000_usize;
    let mut class_hits: BTreeMap<ScenarioClass, usize> = BTreeMap::new();
    let mut valid_family_hits: BTreeMap<CommandFamily, usize> = BTreeMap::new();

    for _ in 0..draws {
        let picked = Generator::select_schema(
            &schemas,
            &state,
            &config,
            ExplorationStrategy::Balanced,
            weights,
            &tracker,
            &mut rng,
        )
        .unwrap();
        *class_hits.entry(picked.scenario_class()).or_insert(0) += 1;
        if picked.scenario_class() == ScenarioClass::Valid {
            *valid_family_hits.entry(picked.family()).or_insert(0) += 1;
        }
    }

    let valid_share = class_hits[&ScenarioClass::Valid] as f64 / draws as f64;
    let idem_share = class_hits[&ScenarioClass::Idempotent] as f64 / draws as f64;
    let neg_share = class_hits[&ScenarioClass::Negative] as f64 / draws as f64;
    assert!(
        (valid_share - 0.70).abs() < 0.03,
        "valid_share={valid_share}"
    );
    assert!((idem_share - 0.20).abs() < 0.03, "idem_share={idem_share}");
    assert!((neg_share - 0.10).abs() < 0.03, "neg_share={neg_share}");

    let valid_total = class_hits[&ScenarioClass::Valid] as f64;
    let expected_fam_share = 1.0 / valid_family_hits.len() as f64;
    for (fam, &cnt) in &valid_family_hits {
        let share = cnt as f64 / valid_total;
        assert!(
            (share - expected_fam_share).abs() < 0.04,
            "family {fam} share={share}, expected~={expected_fam_share}"
        );
    }

    // Boundary `u64::MAX` weights on a 3-class state must never overflow!
    let max_weights = ScenarioWeights {
        valid: u64::MAX,
        idempotent: u64::MAX,
        negative: u64::MAX,
    };
    for _ in 0..50 {
        let picked = Generator::select_schema(
            &schemas,
            &state,
            &config,
            ExplorationStrategy::CoverageGuided,
            max_weights,
            &tracker,
            &mut rng,
        );
        assert!(picked.is_some());
    }
}

#[test]
fn zero_weight_fallback_handles_both_negative_disabled_and_negative_enabled_fixtures() {
    // Fixture A: `include_negative = false`, `enable_multi_target = false`, `weights = (0, 100, 0)`.
    // At s0 ONLY `LaunchValid` exists, so step 0 launches a VM via fallback and steps 1..20 are 100% Idempotent!
    let cfg_no_neg = ModelConfig {
        include_negative: false,
        include_idempotent: true,
        enable_multi_target: false,
        ..ModelConfig::default()
    };
    let gen_cfg = GeneratorConfig {
        seed: 99,
        steps: 20,
        strategy: ExplorationStrategy::CoverageGuided,
        weights: ScenarioWeights {
            valid: 0,
            idempotent: 100,
            negative: 0,
        },
        campaign_base_seed: None,
        case_index: None,
    };
    let (trace_a, _) = Generator::generate_trace(&cfg_no_neg, &gen_cfg).unwrap();
    assert_eq!(trace_a.actions.len(), 20);
    assert!(matches!(trace_a.actions[0], MultipassAction::Launch { .. }));

    let mut s = predict(&MultipassState::new(), &trace_a.actions[0]).next_state;
    for action in &trace_a.actions[1..] {
        let pred = predict(&s, action);
        assert_eq!(pred.outcome, ExpectedOutcome::Success);
        assert_eq!(pred.next_state, s, "steps 1..20 must be idempotent no-ops");
        s = pred.next_state;
    }

    // Fixture B: `include_negative = true`, `enable_multi_target = false`, `weights = (0, 100, 0)`.
    // At s0 both `Valid` and `Negative` exist while `Idempotent` is absent; once `LaunchValid` runs,
    // all subsequent steps must be Idempotent!
    let cfg_with_neg = ModelConfig {
        include_negative: true,
        include_idempotent: true,
        enable_multi_target: false,
        ..ModelConfig::default()
    };
    let (trace_b, _) = Generator::generate_trace(
        &cfg_with_neg,
        &GeneratorConfig {
            seed: 7,
            steps: 30,
            ..gen_cfg
        },
    )
    .unwrap();
    assert_eq!(trace_b.actions.len(), 30);
    let mut state_b = MultipassState::new();
    let mut launched_once = false;
    for action in &trace_b.actions {
        let pred = predict(&state_b, action);
        if launched_once {
            assert_eq!(pred.outcome, ExpectedOutcome::Success);
            assert_eq!(pred.next_state, state_b);
        } else if !pred.next_state.vms.is_empty() {
            launched_once = true;
        }
        state_b = pred.next_state;
    }
    assert!(launched_once);

    // Invalid generator/campaign configs rejected upfront:
    assert_eq!(
        Generator::generate_trace(
            &ModelConfig::default(),
            &GeneratorConfig {
                steps: 0,
                ..GeneratorConfig::default()
            }
        )
        .unwrap_err(),
        GeneratorError::ZeroSteps
    );
    assert_eq!(
        Generator::generate_trace(
            &cfg_no_neg,
            &GeneratorConfig {
                weights: ScenarioWeights {
                    valid: 0,
                    idempotent: 0,
                    negative: 100
                },
                ..GeneratorConfig::default()
            }
        )
        .unwrap_err(),
        GeneratorError::ZeroEnabledClassWeight
    );
}

struct FailingHookAdapter {
    fail_execute_at: Option<usize>,
    fail_observe_at: Option<usize>,
    execute_idx: usize,
    observe_idx: usize,
    inner: SimulatedAdapter,
}

impl FailingHookAdapter {
    fn new(fault: Option<SimulatorFault>) -> Self {
        Self {
            fail_execute_at: None,
            fail_observe_at: None,
            execute_idx: 0,
            observe_idx: 0,
            inner: SimulatedAdapter::new(fault),
        }
    }
}

impl MultipassAdapter for FailingHookAdapter {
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
        self.inner.reset(config)
    }

    fn execute(
        &mut self,
        action: &MultipassAction,
        config: &ModelConfig,
    ) -> Result<CommandReceipt, AdapterError> {
        let cur = self.execute_idx;
        self.execute_idx += 1;
        if self.fail_execute_at == Some(cur) {
            return Err(AdapterError::Spawn {
                bin: "multipass".into(),
                message: "ENOENT".into(),
            });
        }
        self.inner.execute(action, config)
    }

    fn observe(
        &mut self,
        expected_state: &MultipassState,
        config: &ModelConfig,
    ) -> Result<ObservationBundle, AdapterError> {
        let cur = self.observe_idx;
        self.observe_idx += 1;
        // Note: `observe_idx == 0` is `InitialReset`'s observe! Step 0's observe is `1`, Step 1's is `2`.
        if self.fail_observe_at == Some(cur) {
            return Err(AdapterError::TimedOut {
                command: "multipass info".into(),
                timeout_ms: 250,
            });
        }
        self.inner.observe(expected_state, config)
    }
}

#[test]
fn executed_coverage_separates_spawn_failure_observation_failure_and_model_divergence() {
    let config = ModelConfig::default();
    let default_spec = spec();
    let seq: Vec<MultipassAction> = [
        "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
        "suspend pbt-vm1",
        "start pbt-vm1",
    ]
    .iter()
    .map(|s| MultipassAction::parse_flexible(s, &default_spec).unwrap())
    .collect();

    // 1. Spawn failure at step 0 (`receipt: None`):
    let mut spawn_fail = FailingHookAdapter::new(None);
    spawn_fail.fail_execute_at = Some(0);
    let tr_spawn = TestRunner::run_actions(
        &mut spawn_fail,
        &config,
        &seq,
        &RunnerOptions {
            cleanup_policy: CleanupPolicy::Never,
            generation: None,
        },
    )
    .unwrap();
    let mut cov_spawn = ExecutedCampaignTracker::new();
    cov_spawn.record_executed_trace(&tr_spawn);
    let rep_spawn = cov_spawn.to_report();
    assert_eq!(rep_spawn.steps_attempted, 1);
    assert_eq!(rep_spawn.commands_with_receipt, 0);
    assert_eq!(rep_spawn.steps_verified, 0);
    assert!(rep_spawn.verified_atoms.is_empty());
    assert!(rep_spawn.unverified_target_atoms.is_empty());

    // 2. Observation failure at step 1 (`launch` verified at step 0; `suspend` got receipt, then `observe` failed):
    let mut obs_fail = FailingHookAdapter::new(None);
    // `observe_idx`: 0 = step 0 (`launch`), 1 = step 1 (`suspend`)
    obs_fail.fail_observe_at = Some(1);
    let tr_obs = TestRunner::run_actions(
        &mut obs_fail,
        &config,
        &seq,
        &RunnerOptions {
            cleanup_policy: CleanupPolicy::Never,
            generation: None,
        },
    )
    .unwrap();
    let mut cov_obs = ExecutedCampaignTracker::new();
    cov_obs.record_executed_trace(&tr_obs);
    let rep_obs = cov_obs.to_report();
    assert_eq!(rep_obs.steps_attempted, 2);
    assert_eq!(rep_obs.commands_with_receipt, 2);
    assert_eq!(rep_obs.steps_verified, 1);
    assert!(rep_obs.verified_atoms.iter().any(|ac| {
        ac.atom == CoverageAtom::BootTransition(BootTransitionKind::InitialLaunchBoot)
    }));
    assert!(!rep_obs.unverified_target_atoms.is_empty());

    // 3. Model divergence (`ResumeRotatesBootId` on step 2 `start pbt-vm1`):
    //    `SuspendResumePreservation` MUST be in `unverified_target_atoms`, NOT `verified_atoms`!
    let mut div_sim = SimulatedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId));
    let tr_div =
        TestRunner::run_actions(&mut div_sim, &config, &seq, &RunnerOptions::default()).unwrap();
    let mut cov_div = ExecutedCampaignTracker::new();
    cov_div.record_executed_trace(&tr_div);
    let rep_div = cov_div.to_report();
    assert_eq!(rep_div.steps_attempted, 3);
    assert_eq!(rep_div.commands_with_receipt, 3);
    assert_eq!(rep_div.steps_verified, 2);
    assert!(!rep_div.verified_atoms.iter().any(|ac| {
        ac.atom == CoverageAtom::BootTransition(BootTransitionKind::SuspendResumePreservation)
    }));
    assert!(rep_div.unverified_target_atoms.iter().any(|ac| {
        ac.atom == CoverageAtom::BootTransition(BootTransitionKind::SuspendResumePreservation)
    }));
}

#[test]
fn legacy_three_field_generation_metadata_replays_while_regenerate_requires_complete_settings() {
    let legacy_json = r#"{
        "schema_version": 1,
        "generation": {
            "seed": 7,
            "generator_version": "1",
            "strategy": "legacy-custom"
        },
        "actions": [
            {
                "Launch": {
                    "vm": "pbt-legacy",
                    "spec": { "cpus": 2, "memory_mib": 1024, "disk_mib": 5120 }
                }
            }
        ]
    }"#;

    let trace = TraceArtifact::from_json_str_validated(legacy_json)
        .expect("legacy 3-field GenerationMetadata must still load for replay");
    let mut sim = SimulatedAdapter::new(None);
    let replayed = TestRunner::run_actions(
        &mut sim,
        &trace.config,
        &trace.actions,
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(replayed.status, TraceStatus::Passed);

    // Version-1 metadata is rejected by `regenerate_trace` with `UnsupportedGeneratorVersion`,
    // while current-version metadata still requires recognized strategy + complete settings!
    let v1_meta = trace.generation.as_ref().unwrap();
    assert_eq!(
        Generator::regenerate_trace(&trace.config, v1_meta).unwrap_err(),
        GeneratorError::UnsupportedGeneratorVersion {
            found: "1".into(),
            supported: GENERATOR_VERSION,
        }
    );

    let mut meta = v1_meta.clone();
    meta.generator_version = GENERATOR_VERSION.into();
    assert_eq!(
        Generator::regenerate_trace(&trace.config, &meta).unwrap_err(),
        GeneratorError::UnsupportedStrategy {
            found: "legacy-custom".into()
        }
    );

    let mut missing_steps = meta.clone();
    missing_steps.strategy = "coverage".into();
    assert_eq!(
        Generator::regenerate_trace(&trace.config, &missing_steps).unwrap_err(),
        GeneratorError::MissingMetadataField {
            field: "requested_steps"
        }
    );

    let mut missing_weights = missing_steps;
    missing_weights.requested_steps = Some(15);
    assert_eq!(
        Generator::regenerate_trace(&trace.config, &missing_weights).unwrap_err(),
        GeneratorError::MissingMetadataField { field: "weights" }
    );
}

#[test]
fn standalone_regeneration_from_non_default_failing_trace_restores_walk_and_reproduces_fault() {
    let custom_model = ModelConfig {
        max_instances: 3,
        max_running_instances: 2,
        ..ModelConfig::default()
    };
    let campaign_cfg = CampaignConfig {
        base_seed: 10,
        cases: 20,
        steps_per_case: 22,
        strategy: ExplorationStrategy::Balanced,
        weights: ScenarioWeights {
            valid: 50,
            idempotent: 20,
            negative: 30,
        },
        cleanup_policy: CleanupPolicy::Always,
    };

    let mut sim = SimulatedAdapter::new(Some(SimulatorFault::ResumeRotatesBootId));
    let (summary, failing_trace) =
        CampaignRunner::run(&mut sim, &custom_model, &campaign_cfg).unwrap();
    assert_eq!(summary.status, TraceStatus::Failed);
    assert!(
        failing_trace.steps.len() < 22,
        "expected mid-walk failure before step 22"
    );

    // Round-trip ONLY the failing `TraceArtifact` through JSON (discarding `summary`).
    let serialized = serde_json::to_string_pretty(&failing_trace).unwrap();
    let reloaded = TraceArtifact::from_json_str_validated(&serialized).unwrap();
    let saved_meta = reloaded
        .generation
        .as_ref()
        .expect("generation metadata saved");

    let (regenerated, _) = Generator::regenerate_trace(&reloaded.config, saved_meta).unwrap();
    assert_eq!(regenerated.actions.len(), 22);
    assert_eq!(regenerated.actions, reloaded.actions);

    // Replay regenerated actions against the simulator fault recorded in `reloaded.environment`!
    let recorded_fault = reloaded
        .environment
        .as_ref()
        .and_then(|e| e.simulator_fault);
    assert_eq!(recorded_fault, Some(SimulatorFault::ResumeRotatesBootId));
    let mut replay_sim = SimulatedAdapter::new(recorded_fault);
    let replayed = TestRunner::run_actions(
        &mut replay_sim,
        &reloaded.config,
        &regenerated.actions,
        &RunnerOptions::default(),
    )
    .unwrap();
    assert_eq!(replayed.failure_signature, reloaded.failure_signature);
}

#[test]
fn pinned_witness_campaigns_automatically_discover_all_nine_simulator_faults() {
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
        let (summary, trace) = CampaignRunner::run(&mut sim, &config, &campaign).unwrap();
        assert_eq!(
            summary.status,
            TraceStatus::Failed,
            "CoverageGuided campaign failed to discover {fault:?}"
        );
        let Some(FailureKind::ModelDivergence {
            command_family,
            expected_outcome,
            actual_outcome,
            mismatch_kinds,
        }) = trace.failure_signature.as_ref().map(|s| &s.kind)
        else {
            panic!("expected ModelDivergence signature for {fault:?}");
        };

        // Verify each fault failed via its genuine expected checker path!
        match fault {
            SimulatorFault::SilentForceStopFailureOnRunning => {
                assert_eq!(*command_family, CommandFamily::Stop);
                assert_eq!(
                    *actual_outcome,
                    ActualOutcomeSignature::UnclassifiedExit { exit_code: 2 }
                );
                assert!(mismatch_kinds.contains(&MismatchKind::LifecycleState));
            }
            SimulatorFault::ResumeRotatesBootId => {
                assert_eq!(*command_family, CommandFamily::Start);
                assert!(mismatch_kinds.contains(&MismatchKind::BootIdentity(
                    BootIdentityReason::ChangedWithinSameEra
                )));
            }
            SimulatorFault::ColdStartReusesBootId => {
                assert_eq!(*command_family, CommandFamily::Start);
                assert!(mismatch_kinds.contains(&MismatchKind::BootIdentity(
                    BootIdentityReason::ReusedAcrossEras
                )));
            }
            SimulatorFault::BrokenSnapshotReparenting => {
                assert_eq!(*command_family, CommandFamily::DeleteSnapshot);
                assert!(mismatch_kinds.contains(&MismatchKind::SnapshotMetadata));
            }
            SimulatorFault::DuplicateRestartSkipsReboot => {
                assert_eq!(*command_family, CommandFamily::Snapshot);
                assert_eq!(
                    *expected_outcome,
                    ExpectedOutcome::Rejected(RejectionKind::SnapshotNameTaken)
                );
                assert!(mismatch_kinds.contains(&MismatchKind::BootIdentity(
                    BootIdentityReason::ReusedAcrossEras
                )));
            }
            SimulatorFault::SwallowedMissingInstanceInBatch => {
                assert_eq!(
                    *expected_outcome,
                    ExpectedOutcome::Rejected(RejectionKind::MissingInstance)
                );
                assert_eq!(*actual_outcome, ActualOutcomeSignature::Success);
            }
            SimulatorFault::GhostDeletedInstance => {
                assert_eq!(*command_family, CommandFamily::DeleteInstance);
                assert!(mismatch_kinds.contains(&MismatchKind::UnexpectedInstance));
                assert!(mismatch_kinds.contains(&MismatchKind::DeletedInstanceStillPresent));
            }
            SimulatorFault::RestartPreservesBootId => {
                assert_eq!(*command_family, CommandFamily::Restart);
                assert!(mismatch_kinds.contains(&MismatchKind::BootIdentity(
                    BootIdentityReason::ReusedAcrossEras
                )));
            }
            SimulatorFault::RestoreLeavesHeadUnchanged => {
                assert_eq!(*command_family, CommandFamily::Snapshot);
                assert_eq!(*expected_outcome, ExpectedOutcome::Success);
                assert!(mismatch_kinds.contains(&MismatchKind::SnapshotMetadata));
                assert!(mismatch_kinds.contains(&MismatchKind::SnapshotChildrenTree));
            }
            SimulatorFault::CloneCopiesSnapshots => {
                assert_eq!(*command_family, CommandFamily::Clone);
                assert_eq!(*expected_outcome, ExpectedOutcome::Success);
                assert!(mismatch_kinds.contains(&MismatchKind::SnapshotSet));
                assert!(mismatch_kinds.contains(&MismatchKind::SnapshotCount));
            }
        }
    }
}

#[test]
fn per_source_clone_schemas_match_instantiated_atoms_across_two_stopped_vms() {
    use multipass_pbt::generation::{CoverageAtom, schema_atoms, transition_atoms};
    use multipass_pbt::model::{
        ActionSchema, CloneNamingSchema, ModelConfig, MultipassAction, MultipassState,
        NameAllocator, ScenarioClass, SingleVmTargetSchema, action_schemas, instantiate, predict,
    };
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    let config = ModelConfig {
        max_instances: 5,
        ..ModelConfig::default()
    };
    let spec = config.min_valid_spec();

    // Build state with two stopped VMs whose auto-name availability and snapshot counts differ:
    // - `vm-a`: has a snapshot `s1` AND `vm-a-clone1` already exists (auto-name collision!).
    // - `vm-b`: has 0 snapshots AND `vm-b-clone1` is free.
    let mut state = MultipassState::new();
    for act in [
        MultipassAction::Launch {
            vm: "vm-a".to_string(),
            spec: spec.clone(),
        },
        MultipassAction::Stop {
            targets: multipass_pbt::model::TargetSelector::Names(vec!["vm-a".to_string()]),
            force: false,
        },
        MultipassAction::Snapshot {
            vm: "vm-a".to_string(),
            name: Some("s1".to_string()),
            comment: None,
            restart: false,
        },
        MultipassAction::Launch {
            vm: "vm-a-clone1".to_string(),
            spec: spec.clone(),
        },
        MultipassAction::Launch {
            vm: "vm-b".to_string(),
            spec,
        },
        MultipassAction::Stop {
            targets: multipass_pbt::model::TargetSelector::Names(vec!["vm-b".to_string()]),
            force: false,
        },
    ] {
        state = predict(&state, &act).next_state;
    }

    let schemas = action_schemas(&state, &config);
    // `vm-a` must emit a Negative Auto schema (collision), while `vm-b` emits a Valid Auto schema.
    assert!(schemas.contains(&ActionSchema::Clone {
        class: ScenarioClass::Negative,
        source: SingleVmTargetSchema::Existing("vm-a".to_string()),
        naming: CloneNamingSchema::Auto,
    }));
    assert!(schemas.contains(&ActionSchema::Clone {
        class: ScenarioClass::Valid,
        source: SingleVmTargetSchema::Existing("vm-b".to_string()),
        naming: CloneNamingSchema::Auto,
    }));

    let mut rng = StdRng::seed_from_u64(42);
    let mut alloc = NameAllocator::new();
    let mut saw_vm_a_with_snaps = false;
    let mut saw_vm_b_without_snaps = false;

    for schema in schemas
        .iter()
        .filter(|s| s.family() == CommandFamily::Clone)
    {
        let predicted_atoms = schema_atoms(schema, &state, &config);
        let action = instantiate(schema, &state, &config, &mut rng, &mut alloc);
        let pred = predict(&state, &action);
        let actual_atoms = transition_atoms(&state, &action, pred.outcome, &pred.next_state);
        assert_eq!(
            predicted_atoms, actual_atoms,
            "schema_atoms drifted from transition_atoms for {schema:?} -> {action:?}"
        );
        if actual_atoms.contains(&CoverageAtom::CloneCreated {
            auto_named: false,
            source_had_snapshots: true,
        }) {
            saw_vm_a_with_snaps = true;
        }
        if actual_atoms.contains(&CoverageAtom::CloneCreated {
            auto_named: true,
            source_had_snapshots: false,
        }) {
            saw_vm_b_without_snaps = true;
        }
    }
    assert!(saw_vm_a_with_snaps);
    assert!(saw_vm_b_without_snaps);
}

#[test]
fn pinned_generator_v3_golden_fixture_detects_unversioned_sampler_drift() {
    assert_eq!(GENERATOR_VERSION, "3");
    let config = ModelConfig::default();
    let gen_cfg = GeneratorConfig {
        seed: 20_261_205,
        steps: 6,
        strategy: ExplorationStrategy::CoverageGuided,
        weights: ScenarioWeights::default(),
        campaign_base_seed: None,
        case_index: None,
    };

    let (trace_1, _) = Generator::generate_trace(&config, &gen_cfg).unwrap();
    let (trace_2, _) = Generator::generate_trace(&config, &gen_cfg).unwrap();
    assert_eq!(trace_1.actions, trace_2.actions);

    let cli_lines: Vec<String> = trace_1
        .actions
        .iter()
        .map(|a| a.to_cli_args("noble").join(" "))
        .collect();

    // Pinned version-3 golden sequence for seed=20261205 (bump `GENERATOR_VERSION` if intentionally changed):
    let expected = vec![
        "launch --name pbt-m2waca23 --cpus 4 --memory 1024M --disk 7168M noble",
        "stop --force pbt-m2waca23",
        "restart pbt-m2waca23",
        "start --all",
        "delete --force --all",
        "launch --name pbt-352qtirs --cpus 4 --memory 2048M --disk 7424M noble",
    ];
    assert_eq!(cli_lines, expected);
}
