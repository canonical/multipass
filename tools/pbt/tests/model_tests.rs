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

use multipass_pbt::cli_probe::{
    ActualOutcome, ProbeError, classify_command_output, parse_detailed_snapshots_json,
    parse_info_json, parse_list_json, parse_snapshots_json,
};
use multipass_pbt::model::{
    ActionSchema, BootIdentityChecker, BootIdentityReason, DetailedSnapshotObs, ExpectedOutcome,
    InfoEntryObs, LifecycleState, ListEntryObs, MismatchKind, ModelConfig, MultipassAction,
    MultipassState, NameAllocator, RawObservation, RejectionKind, ResourceSettingsObs,
    ResourceSpec, ScenarioClass, TargetSelector, action_schemas, compare_observation,
    format_human_readable_bytes, format_human_readable_mib, instantiate, predict,
};
use rand::{SeedableRng, rngs::StdRng};
use std::collections::{BTreeMap, BTreeSet};

fn std_spec() -> ResourceSpec {
    ResourceSpec {
        cpus: 2,
        memory_mib: 1024,
        disk_mib: 6144,
    }
}

#[test]
fn action_schemas_is_pure_and_respects_instance_and_running_caps() {
    let config = ModelConfig {
        max_instances: 3,
        max_running_instances: 2,
        ..ModelConfig::default()
    };
    let s0 = MultipassState::new();

    // Repeated calls must return identical schemas without mutating anything.
    let first = action_schemas(&s0, &config);
    let second = action_schemas(&s0, &config);
    assert_eq!(first, second);
    assert!(first.contains(&ActionSchema::LaunchValid));

    // Launch 2 VMs -> running_count == 2 == max_running_instances; LaunchValid must disappear!
    let s1 = predict(
        &s0,
        &MultipassAction::Launch {
            vm: "pbt-vm1".into(),
            spec: std_spec(),
        },
    )
    .next_state;
    assert!(action_schemas(&s1, &config).contains(&ActionSchema::LaunchValid));

    let s2 = predict(
        &s1,
        &MultipassAction::Launch {
            vm: "pbt-vm2".into(),
            spec: std_spec(),
        },
    )
    .next_state;
    assert_eq!(s2.instance_count(), 2);
    assert_eq!(s2.running_count(), 2);
    assert!(!action_schemas(&s2, &config).contains(&ActionSchema::LaunchValid));

    // Stop vm1 -> running_count == 1 < 2, instance_count == 2 < 3 -> LaunchValid re-enabled!
    let s3 = predict(
        &s2,
        &MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
            force: false,
        },
    )
    .next_state;
    assert_eq!(s3.running_count(), 1);
    assert!(action_schemas(&s3, &config).contains(&ActionSchema::LaunchValid));

    // Launch vm3 -> instance_count == 3 == max_instances -> LaunchValid blocked even if we stop all!
    let s4 = predict(
        &s3,
        &MultipassAction::Launch {
            vm: "pbt-vm3".into(),
            spec: std_spec(),
        },
    )
    .next_state;
    let s5 = predict(
        &s4,
        &MultipassAction::Stop {
            targets: TargetSelector::All,
            force: true,
        },
    )
    .next_state;
    assert_eq!(s5.instance_count(), 3);
    assert_eq!(s5.running_count(), 0);
    assert!(!action_schemas(&s5, &config).contains(&ActionSchema::LaunchValid));

    // Also `start --all` must NOT be emitted when instance_count (3) > max_running_instances (2)!
    assert!(!action_schemas(&s5, &config).iter().any(|sc| matches!(
        sc,
        ActionSchema::Start {
            targets: multipass_pbt::model::TargetSchema::All,
            ..
        }
    )));

    // Delete vm1 -> instance_count drops to 2 < 3 -> LaunchValid re-enabled!
    let s6 = predict(
        &s5,
        &MultipassAction::DeleteInstances {
            targets: TargetSelector::Names(vec!["pbt-vm1".into()]),
            force: true,
        },
    )
    .next_state;
    assert!(s6.deleted_vms.contains("pbt-vm1"));
    assert!(action_schemas(&s6, &config).contains(&ActionSchema::LaunchValid));
}

#[test]
fn memory_size_human_readable_matches_cpp_rounding_and_128mib_grid_is_injective() {
    assert_eq!(format_human_readable_bytes(512), "512B");
    assert_eq!(format_human_readable_mib(512), "512.0MiB");
    assert_eq!(format_human_readable_mib(768), "768.0MiB");
    assert_eq!(format_human_readable_mib(1023), "1023.0MiB");
    assert_eq!(format_human_readable_mib(1024), "1.0GiB");
    assert_eq!(format_human_readable_mib(1280), "1.2GiB"); // 1.25 -> round-half-to-even -> 1.2
    assert_eq!(format_human_readable_mib(1408), "1.4GiB"); // 1.375 -> 1.4
    assert_eq!(format_human_readable_mib(1500), "1.5GiB");
    assert_eq!(format_human_readable_mib(1536), "1.5GiB");
    assert_eq!(format_human_readable_mib(1792), "1.8GiB"); // 1.75 -> round-half-to-even -> 1.8

    // Every 128 MiB step in 512..=20480 MiB maps to a distinct formatted string!
    let mut seen = BTreeSet::new();
    for mib in (512..=20480).step_by(128) {
        let formatted = format_human_readable_mib(mib);
        assert!(
            seen.insert(formatted.clone()),
            "duplicate formatted string {formatted} at {mib} MiB"
        );
    }
}

#[test]
fn lifecycle_transitions_and_boot_era_rules_match_daemon_semantics() {
    let mut s = MultipassState::new();

    // Launch -> Running, era 1
    let p = predict(
        &s,
        &MultipassAction::Launch {
            vm: "pbt-a1".into(),
            spec: std_spec(),
        },
    );
    assert_eq!(p.outcome, ExpectedOutcome::Success);
    s = p.next_state;
    assert_eq!(s.vms["pbt-a1"].lifecycle, LifecycleState::Running);
    assert_eq!(s.vms["pbt-a1"].boot_era, 1);

    // Idempotent start on Running -> era stays 1
    let p = predict(
        &s,
        &MultipassAction::Start {
            targets: TargetSelector::Names(vec!["pbt-a1".into()]),
        },
    );
    assert_eq!(p.outcome, ExpectedOutcome::Success);
    assert_eq!(p.next_state.vms["pbt-a1"].boot_era, 1);

    // Suspend -> Suspended, era stays 1; graceful stop on Suspended -> Rejected(InvalidLifecycleState)
    s = predict(
        &s,
        &MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["pbt-a1".into()]),
        },
    )
    .next_state;
    assert_eq!(s.vms["pbt-a1"].lifecycle, LifecycleState::Suspended);

    let bad_stop = predict(
        &s,
        &MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-a1".into()]),
            force: false,
        },
    );
    assert_eq!(
        bad_stop.outcome,
        ExpectedOutcome::Rejected(RejectionKind::InvalidLifecycleState)
    );
    assert_eq!(
        bad_stop.next_state.vms["pbt-a1"].lifecycle,
        LifecycleState::Suspended
    );

    // Resume from Suspended -> Running, era STILL 1!
    s = predict(
        &s,
        &MultipassAction::Start {
            targets: TargetSelector::Names(vec!["pbt-a1".into()]),
        },
    )
    .next_state;
    assert_eq!(s.vms["pbt-a1"].lifecycle, LifecycleState::Running);
    assert_eq!(s.vms["pbt-a1"].boot_era, 1);

    // Stop -> Stopped; suspend on Stopped -> Idempotent Success, stays Stopped!
    s = predict(
        &s,
        &MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-a1".into()]),
            force: false,
        },
    )
    .next_state;
    assert_eq!(s.vms["pbt-a1"].lifecycle, LifecycleState::Stopped);

    let idemp_susp = predict(
        &s,
        &MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["pbt-a1".into()]),
        },
    );
    assert_eq!(idemp_susp.outcome, ExpectedOutcome::Success);
    assert_eq!(
        idemp_susp.next_state.vms["pbt-a1"].lifecycle,
        LifecycleState::Stopped
    );

    // Start from Stopped -> Running, era increments to 2!
    s = predict(
        &s,
        &MultipassAction::Start {
            targets: TargetSelector::Names(vec!["pbt-a1".into()]),
        },
    )
    .next_state;
    assert_eq!(s.vms["pbt-a1"].boot_era, 2);

    // Suspend then `stop --force` -> Stopped!
    s = predict(
        &s,
        &MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["pbt-a1".into()]),
        },
    )
    .next_state;
    s = predict(
        &s,
        &MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-a1".into()]),
            force: true,
        },
    )
    .next_state;
    assert_eq!(s.vms["pbt-a1"].lifecycle, LifecycleState::Stopped);
}

#[test]
fn snapshot_hierarchy_reparenting_monotonic_naming_and_side_effecting_rejections() {
    let mut s = predict(
        &MultipassState::new(),
        &MultipassAction::Launch {
            vm: "pbt-v1".into(),
            spec: std_spec(),
        },
    )
    .next_state;

    // Snapshot without --restart on Running fails with ConfirmationUnavailable & no side effect
    let p_no_restart = predict(
        &s,
        &MultipassAction::Snapshot {
            vm: "pbt-v1".into(),
            name: None,
            comment: None,
            restart: false,
        },
    );
    assert_eq!(
        p_no_restart.outcome,
        ExpectedOutcome::Rejected(RejectionKind::ConfirmationUnavailable)
    );
    assert_eq!(p_no_restart.next_state, s);

    // Snapshot --restart on Running creates `snapshot1` (parent None), increments boot_era to 2
    s = predict(
        &s,
        &MultipassAction::Snapshot {
            vm: "pbt-v1".into(),
            name: None,
            comment: Some("root".into()),
            restart: true,
        },
    )
    .next_state;
    assert_eq!(s.vms["pbt-v1"].boot_era, 2);
    assert_eq!(s.vms["pbt-v1"].head_snapshot.as_deref(), Some("snapshot1"));

    // Side-effecting rejection: `snapshot --restart --name snapshot1` on Running stops & restarts!
    let dup_restart = predict(
        &s,
        &MultipassAction::Snapshot {
            vm: "pbt-v1".into(),
            name: Some("snapshot1".into()),
            comment: None,
            restart: true,
        },
    );
    assert_eq!(
        dup_restart.outcome,
        ExpectedOutcome::Rejected(RejectionKind::SnapshotNameTaken)
    );
    assert_eq!(dup_restart.next_state.vms["pbt-v1"].boot_era, 3);
    assert_eq!(dup_restart.next_state.vms["pbt-v1"].snapshots.len(), 1);
    s = dup_restart.next_state;

    // Stop, take `mid` (parent = snapshot1), take `leaf` (parent = mid)
    s = predict(
        &s,
        &MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-v1".into()]),
            force: false,
        },
    )
    .next_state;
    s = predict(
        &s,
        &MultipassAction::Snapshot {
            vm: "pbt-v1".into(),
            name: Some("mid".into()),
            comment: None,
            restart: false,
        },
    )
    .next_state;
    s = predict(
        &s,
        &MultipassAction::Snapshot {
            vm: "pbt-v1".into(),
            name: Some("leaf".into()),
            comment: None,
            restart: false,
        },
    )
    .next_state;
    assert_eq!(s.vms["pbt-v1"].total_snapshots_taken, 3);
    assert_eq!(
        s.vms["pbt-v1"].snapshots["leaf"].parent.as_deref(),
        Some("mid")
    );

    // Delete middle snapshot `mid`: `leaf.parent` must become `snapshot1`, `head` stays `leaf`,
    // and next auto-named snapshot must be `snapshot4` (`total_snapshots_taken + 1`)!
    s = predict(
        &s,
        &MultipassAction::DeleteSnapshot {
            vm: "pbt-v1".into(),
            snapshot: "mid".into(),
            force: true,
        },
    )
    .next_state;
    assert_eq!(s.vms["pbt-v1"].snapshots.len(), 2);
    assert_eq!(
        s.vms["pbt-v1"].snapshots["leaf"].parent.as_deref(),
        Some("snapshot1")
    );
    assert_eq!(s.vms["pbt-v1"].head_snapshot.as_deref(), Some("leaf"));

    s = predict(
        &s,
        &MultipassAction::Snapshot {
            vm: "pbt-v1".into(),
            name: None,
            comment: None,
            restart: false,
        },
    )
    .next_state;
    assert!(s.vms["pbt-v1"].snapshots.contains_key("snapshot4"));
    assert_eq!(
        s.vms["pbt-v1"].snapshots["snapshot4"].parent.as_deref(),
        Some("leaf")
    );

    // Delete head (`snapshot4`) -> head rewinds to `leaf`!
    s = predict(
        &s,
        &MultipassAction::DeleteSnapshot {
            vm: "pbt-v1".into(),
            snapshot: "snapshot4".into(),
            force: true,
        },
    )
    .next_state;
    assert_eq!(s.vms["pbt-v1"].head_snapshot.as_deref(), Some("leaf"));
}

#[test]
fn multi_target_atomic_gate_and_partial_stop_semantics() {
    let mut s = predict(
        &MultipassState::new(),
        &MultipassAction::Launch {
            vm: "pbt-v1".into(),
            spec: std_spec(),
        },
    )
    .next_state;
    s = predict(
        &s,
        &MultipassAction::Launch {
            vm: "pbt-v2".into(),
            spec: std_spec(),
        },
    )
    .next_state;
    s = predict(
        &s,
        &MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["pbt-v2".into()]),
        },
    )
    .next_state;

    // 1. Atomic missing gate: `stop pbt-v1 pbt-missing` fails UP FRONT without stopping pbt-v1!
    let atomic_fail = predict(
        &s,
        &MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-v1".into(), "pbt-missing".into()]),
            force: false,
        },
    );
    assert_eq!(
        atomic_fail.outcome,
        ExpectedOutcome::Rejected(RejectionKind::MissingInstance)
    );
    assert_eq!(
        atomic_fail.next_state.vms["pbt-v1"].lifecycle,
        LifecycleState::Running
    );

    // 2. Positional fail-early: `stop pbt-v1 pbt-v2` stops pbt-v1 FIRST, then fails on pbt-v2!
    let partial_fail = predict(
        &s,
        &MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-v1".into(), "pbt-v2".into()]),
            force: false,
        },
    );
    assert_eq!(
        partial_fail.outcome,
        ExpectedOutcome::Rejected(RejectionKind::InvalidLifecycleState)
    );
    assert_eq!(
        partial_fail.next_state.vms["pbt-v1"].lifecycle,
        LifecycleState::Stopped
    );
    assert_eq!(
        partial_fail.next_state.vms["pbt-v2"].lifecycle,
        LifecycleState::Suspended
    );
}

#[test]
fn boot_identity_checker_detects_stale_cold_boot_and_unexpected_resume_reboot() {
    let mut checker = BootIdentityChecker::new();
    let s1 = predict(
        &MultipassState::new(),
        &MultipassAction::Launch {
            vm: "pbt-v1".into(),
            spec: std_spec(),
        },
    )
    .next_state;

    let mut mismatches = Vec::new();
    checker.verify_and_record(
        &s1,
        &BTreeMap::from([("pbt-v1".into(), "uuid-boot-1".into())]),
        &mut mismatches,
    );
    assert!(mismatches.is_empty());

    // Suspend -> Start keeps era 1; changing UUID must fail!
    let s_susp = predict(
        &s1,
        &MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["pbt-v1".into()]),
        },
    )
    .next_state;
    let s_resumed = predict(
        &s_susp,
        &MultipassAction::Start {
            targets: TargetSelector::Names(vec!["pbt-v1".into()]),
        },
    )
    .next_state;

    let mut bad_resume = checker.clone();
    bad_resume.verify_and_record(
        &s_resumed,
        &BTreeMap::from([("pbt-v1".into(), "uuid-unexpected-new".into())]),
        &mut mismatches,
    );
    assert_eq!(mismatches.len(), 1);
    assert_eq!(
        mismatches[0].kind,
        MismatchKind::BootIdentity(BootIdentityReason::ChangedWithinSameEra)
    );

    // Valid resume preserves uuid-boot-1
    mismatches.clear();
    checker.verify_and_record(
        &s_resumed,
        &BTreeMap::from([("pbt-v1".into(), "uuid-boot-1".into())]),
        &mut mismatches,
    );
    assert!(mismatches.is_empty());

    // Stop -> Start increments era to 2; reusing uuid-boot-1 must fail!
    let s_stopped = predict(
        &s_resumed,
        &MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-v1".into()]),
            force: false,
        },
    )
    .next_state;
    let s_cold = predict(
        &s_stopped,
        &MultipassAction::Start {
            targets: TargetSelector::Names(vec!["pbt-v1".into()]),
        },
    )
    .next_state;

    let mut bad_cold = checker.clone();
    bad_cold.verify_and_record(
        &s_cold,
        &BTreeMap::from([("pbt-v1".into(), "uuid-boot-1".into())]),
        &mut mismatches,
    );
    assert_eq!(mismatches.len(), 1);
    assert_eq!(
        mismatches[0].kind,
        MismatchKind::BootIdentity(BootIdentityReason::ReusedAcrossEras)
    );

    // Fresh UUID passes!
    mismatches.clear();
    checker.verify_and_record(
        &s_cold,
        &BTreeMap::from([("pbt-v1".into(), "uuid-boot-2".into())]),
        &mut mismatches,
    );
    assert!(mismatches.is_empty());
}

#[test]
fn stderr_classifier_distinguishes_typed_rejections_from_infrastructure_errors() {
    assert_eq!(
        classify_command_output(
            "multipass start pbt-x",
            Some(2),
            "",
            "start failed: Instance 'pbt-x' does not exist."
        )
        .unwrap(),
        ActualOutcome::Rejected(RejectionKind::MissingInstance)
    );
    assert_eq!(
        classify_command_output(
            "multipass snapshot pbt-x --name s1",
            Some(2),
            "",
            "snapshot failed: Snapshot already exists: pbt-x.s1"
        )
        .unwrap(),
        ActualOutcome::Rejected(RejectionKind::SnapshotNameTaken)
    );
    assert_eq!(
        classify_command_output(
            "multipass launch --name pbt-x",
            Some(2),
            "",
            "launch failed: instance \"pbt-x\" already exists"
        )
        .unwrap(),
        ActualOutcome::Rejected(RejectionKind::NameAlreadyExists)
    );
    assert_eq!(
        classify_command_output(
            "multipass stop pbt-x",
            Some(2),
            "",
            "stop failed: Cannot shut down suspended instance pbt-x. Use --force to power it off."
        )
        .unwrap(),
        ActualOutcome::Rejected(RejectionKind::InvalidLifecycleState)
    );
    assert_eq!(
        classify_command_output(
            "multipass delete pbt-x",
            Some(2),
            "",
            "Unable to query client for confirmation. Use '--force' to delete without confirmation."
        )
        .unwrap(),
        ActualOutcome::Rejected(RejectionKind::ConfirmationUnavailable)
    );
    assert_eq!(
        classify_command_output(
            "multipass launch --memory 256M",
            Some(2),
            "",
            "launch failed: Invalid arguments supplied\nInvalid memory size value supplied: 256M."
        )
        .unwrap(),
        ActualOutcome::Rejected(RejectionKind::InvalidResources)
    );

    // Socket errors and signals MUST return Err(ProbeError), never Rejected(_)!
    assert!(matches!(
        classify_command_output(
            "multipass start pbt-x",
            Some(2),
            "",
            "start failed: cannot connect to the multipass socket"
        ),
        Err(ProbeError::DaemonUnreachable { .. })
    ));
    assert!(matches!(
        classify_command_output("multipass start pbt-x", None, "", ""),
        Err(ProbeError::TerminatedBySignal { .. })
    ));
}

#[test]
fn json_parsers_and_full_compare_observation_match_json_formatter_output() {
    let config = ModelConfig::default();
    let mut s = predict(
        &MultipassState::new(),
        &MultipassAction::Launch {
            vm: "pbt-v1".into(),
            spec: std_spec(),
        },
    )
    .next_state;
    s = predict(
        &s,
        &MultipassAction::Snapshot {
            vm: "pbt-v1".into(),
            name: None,
            comment: Some("ckpt".into()),
            restart: true,
        },
    )
    .next_state;

    let list_json = r#"{
        "list": [
            {
                "ipv4": ["10.10.0.12"],
                "mounts": 0,
                "name": "pbt-v1",
                "release": "Ubuntu 24.04 LTS",
                "state": "Running",
                "zone": null
            }
        ]
    }"#;
    let info_json = r#"{
        "errors": [],
        "info": {
            "pbt-v1": {
                "cpu_count": "2",
                "disks": { "sda1": { "total": "6000000000", "used": "1800000000" } },
                "image_hash": "abc",
                "image_release": "24.04 LTS",
                "ipv4": ["10.10.0.12"],
                "load": [0.1, 0.05, 0.01],
                "memory": { "total": 996147200, "used": 200000000 },
                "mounts": {},
                "release": "Ubuntu 24.04 LTS",
                "snapshot_count": "1",
                "state": "Running",
                "zone": null
            }
        }
    }"#;
    let snaps_json = r#"{
        "errors": [],
        "info": {
            "pbt-v1": {
                "snapshot1": { "comment": "ckpt", "parent": "" }
            }
        }
    }"#;
    let det_snaps_json = r#"{
        "errors": [],
        "info": {
            "pbt-v1": {
                "snapshots": {
                    "snapshot1": {
                        "children": [],
                        "comment": "ckpt",
                        "cpu_count": "2",
                        "created": "2026-12-05",
                        "disk_space": "6.0GiB",
                        "memory_size": "1.0GiB",
                        "mounts": {},
                        "parent": "",
                        "size": ""
                    }
                }
            }
        }
    }"#;

    let raw = RawObservation {
        list_entries: parse_list_json(list_json).unwrap(),
        info_entries: parse_info_json(info_json).unwrap(),
        deleted_info_missing: BTreeMap::new(),
        resource_settings: BTreeMap::from([(
            "pbt-v1".into(),
            ResourceSettingsObs {
                cpus: "2".into(),
                memory: "1.0GiB".into(),
                disk: "6.0GiB".into(),
            },
        )]),
        snapshots_short: parse_snapshots_json(snaps_json).unwrap(),
        snapshots_detailed: parse_detailed_snapshots_json(det_snaps_json).unwrap(),
        raw_boot_ids: BTreeMap::from([("pbt-v1".into(), "boot-uuid-era2".into())]),
    };

    let mut checker = BootIdentityChecker::new();
    let mismatches = compare_observation(&s, &config, &raw, &mut checker);
    assert!(
        mismatches.is_empty(),
        "unexpected mismatches: {mismatches:?}"
    );

    // Verify mismatch detection when snapshot parent or formatted memory drifts!
    let mut corrupted = raw.clone();
    corrupted
        .resource_settings
        .get_mut("pbt-v1")
        .unwrap()
        .memory = "2.0GiB".into();
    let diffs = compare_observation(&s, &config, &corrupted, &mut checker);
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].kind, MismatchKind::FormattedResource);

    let _ = (
        ListEntryObs {
            state: "Running".into(),
            ipv4: vec![],
        },
        InfoEntryObs {
            state: "Running".into(),
            snapshot_count: Some(0),
            cpu_count: "1".into(),
            ipv4: vec![],
            memory_total_bytes: None,
        },
        DetailedSnapshotObs {
            parent: String::new(),
            comment: String::new(),
            children: BTreeSet::new(),
            cpu_count: "1".into(),
            memory_size: "1.0GiB".into(),
            disk_space: "5.0GiB".into(),
        },
    );
}

#[test]
fn deterministic_random_walk_over_schemas_respects_all_model_invariants() {
    let config = ModelConfig {
        max_instances: 4,
        max_running_instances: 2,
        ..ModelConfig::default()
    };
    let mut rng = StdRng::seed_from_u64(20261205);
    let mut alloc = NameAllocator::new();
    let mut state = MultipassState::new();

    for _step in 0..200 {
        let schemas = action_schemas(&state, &config);
        assert!(!schemas.is_empty());
        let idx = rand::RngExt::random_range(&mut rng, 0..schemas.len());
        let schema = &schemas[idx];
        let action = instantiate(schema, &state, &config, &mut rng, &mut alloc);
        let pred = predict(&state, &action);

        // Verify schema class matches predicted outcome!
        match schema.scenario_class() {
            ScenarioClass::Valid => {
                assert_eq!(pred.outcome, ExpectedOutcome::Success, "action={action:?}");
                assert_ne!(
                    pred.next_state, state,
                    "Valid schema must mutate state: {schema:?}"
                );
            }
            ScenarioClass::Idempotent => {
                assert_eq!(pred.outcome, ExpectedOutcome::Success, "action={action:?}");
                assert_eq!(
                    pred.next_state, state,
                    "Idempotent schema must not mutate state: {schema:?}"
                );
            }
            ScenarioClass::Negative => {
                assert!(
                    matches!(pred.outcome, ExpectedOutcome::Rejected(_)),
                    "Negative schema must predict Rejected(_): {schema:?}"
                );
            }
        }

        // Verify global caps ALWAYS hold!
        assert!(pred.next_state.instance_count() <= config.max_instances);
        assert!(pred.next_state.running_count() <= config.max_running_instances);
        state = pred.next_state;
    }
}

#[test]
fn flexible_action_parser_handles_shorthand_and_json() {
    let default_spec = std_spec();
    let launch = MultipassAction::parse_flexible(
        "launch pbt-abc12345 --cpus 3 --memory 1536M --disk 6G",
        &default_spec,
    )
    .unwrap();
    assert_eq!(
        launch.to_cli_args("noble"),
        vec![
            "launch",
            "--name",
            "pbt-abc12345",
            "--cpus",
            "3",
            "--memory",
            "1536M",
            "--disk",
            "6144M",
            "noble"
        ]
    );

    let snap_del =
        MultipassAction::parse_flexible("delete --force pbt-abc12345.snapshot1", &default_spec)
            .unwrap();
    assert_eq!(
        snap_del,
        MultipassAction::DeleteSnapshot {
            vm: "pbt-abc12345".into(),
            snapshot: "snapshot1".into(),
            force: true,
        }
    );

    let snap_take = MultipassAction::parse_flexible(
        "snapshot pbt-abc12345 --restart --name custom1 --comment 'my note'",
        &default_spec,
    )
    .unwrap();
    assert_eq!(
        snap_take,
        MultipassAction::Snapshot {
            vm: "pbt-abc12345".into(),
            name: Some("custom1".into()),
            comment: Some("my note".into()),
            restart: true,
        }
    );

    let as_json = serde_json::to_string(&snap_take).unwrap();
    assert_eq!(
        MultipassAction::parse_flexible(&as_json, &default_spec).unwrap(),
        snap_take
    );

    let restart_ro = MultipassAction::parse_flexible(
        "multipass restart --running-only pbt-abc12345 pbt-def67890",
        &default_spec,
    )
    .unwrap();
    assert_eq!(
        restart_ro,
        MultipassAction::Restart {
            targets: TargetSelector::Names(vec!["pbt-abc12345".into(), "pbt-def67890".into()]),
            running_only: true,
        }
    );
    assert_eq!(
        restart_ro.to_cli_args("noble"),
        vec!["restart", "--running-only", "pbt-abc12345", "pbt-def67890"]
    );

    let restore_dest = MultipassAction::parse_flexible(
        "restore --destructive pbt-abc12345.custom1",
        &default_spec,
    )
    .unwrap();
    assert_eq!(
        restore_dest,
        MultipassAction::Restore {
            vm: "pbt-abc12345".into(),
            snapshot: "custom1".into(),
            destructive: true,
        }
    );
    assert_eq!(
        restore_dest.to_cli_args("noble"),
        vec!["restore", "--destructive", "pbt-abc12345.custom1"]
    );
}

#[test]
fn public_module_paths_and_legacy_symbols_remain_preserved() {
    use multipass_pbt::generation::coverage::representative_action_for_schema;
    use multipass_pbt::generation::generator::{TargetBucket, classify_target_bucket};
    use multipass_pbt::model::schema::{
        ActionSchema as LegacyActionSchema, CommandFamily as LegacyCommandFamily,
        InvalidResourceKind as LegacyInvalidResourceKind, MultipassAction as LegacyMultipassAction,
        NameAllocator as LegacyNameAllocator, ScenarioClass as LegacyScenarioClass,
        SingleVmTargetSchema as LegacySingleVmTargetSchema,
        SnapshotNamingSchema as LegacySnapshotNamingSchema,
        SnapshotTargetSchema as LegacySnapshotTargetSchema, TargetSchema as LegacyTargetSchema,
        TargetSelector as LegacyTargetSelector, action_schemas as legacy_action_schemas,
        instantiate as legacy_instantiate,
    };

    let cfg = ModelConfig::default();
    let s0 = MultipassState::new();
    let schemas: Vec<LegacyActionSchema> = legacy_action_schemas(&s0, &cfg);
    assert!(!schemas.is_empty());

    let mut rng = StdRng::seed_from_u64(42);
    let mut alloc = LegacyNameAllocator::new();
    let instantiated: LegacyMultipassAction =
        legacy_instantiate(&schemas[0], &s0, &cfg, &mut rng, &mut alloc);
    let probe: LegacyMultipassAction = representative_action_for_schema(&schemas[0], &s0, &cfg);
    assert_eq!(instantiated.family(), LegacyCommandFamily::Launch);
    assert_eq!(probe.family(), LegacyCommandFamily::Launch);
    assert_eq!(schemas[0].scenario_class(), LegacyScenarioClass::Valid);
    assert_eq!(
        classify_target_bucket(&schemas[0]),
        TargetBucket::NoneOrSingle
    );

    // Touch remaining explicitly-imported schema types so disappearing symbols fail compilation.
    let _ = (
        LegacyInvalidResourceKind::ZeroCpus,
        LegacySingleVmTargetSchema::FreshMissing,
        LegacySnapshotNamingSchema::Auto,
        LegacySnapshotTargetSchema::FreshMissing,
        LegacyTargetSchema::All,
        LegacyTargetSelector::All,
    );
}

#[test]
fn command_extensibility_invariants_hold_across_all_configs_and_nine_commands() {
    use multipass_pbt::generation::coverage::{schema_atoms, transition_atoms};
    use multipass_pbt::model::{check_action_legality, instantiate_probe};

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

    for (cfg_idx, cfg) in configs.iter().enumerate() {
        let mut rng = StdRng::seed_from_u64(50_000 + cfg_idx as u64);
        let mut alloc = NameAllocator::new();
        let mut state = MultipassState::new();

        for _step in 0..45 {
            let schemas = action_schemas(&state, cfg);
            assert!(!schemas.is_empty());

            for schema in &schemas {
                let probe_action = instantiate_probe(schema, &state, cfg);
                let probe_pred = predict(&state, &probe_action);
                check_action_legality(&state, &probe_action, &probe_pred, cfg).unwrap_or_else(
                    |err| {
                        panic!("instantiate_probe produced illegal action for {schema:?}: {err}");
                    },
                );

                let mut sub_rng = StdRng::seed_from_u64(rand::RngExt::random(&mut rng));
                let mut sub_alloc = alloc.clone();
                let real_action = instantiate(schema, &state, cfg, &mut sub_rng, &mut sub_alloc);
                let real_pred = predict(&state, &real_action);
                check_action_legality(&state, &real_action, &real_pred, cfg).unwrap_or_else(
                    |err| {
                        panic!("instantiate produced illegal action for {schema:?}: {err}");
                    },
                );

                assert_eq!(
                    schema_atoms(schema, &state, cfg),
                    transition_atoms(
                        &state,
                        &real_action,
                        real_pred.outcome,
                        &real_pred.next_state
                    ),
                    "schema_atoms diverged from transition_atoms for {schema:?}"
                );

                // Generic AST laws on every generated action
                let identity_mapped = real_action
                    .map_identifiers(&mut |vm| vm.to_string(), &mut |snap| snap.to_string());
                assert_eq!(identity_mapped, real_action);
                assert_eq!(
                    real_action.without_vm("pbt-unreferenced-sentinel"),
                    Some(real_action.clone())
                );
                if let Some(sel) = real_action.target_selector().cloned() {
                    assert_eq!(
                        real_action.with_target_selector(sel),
                        Some(real_action.clone())
                    );
                }
            }

            let chosen_idx = rand::RngExt::random_range(&mut rng, 0..schemas.len());
            let chosen = instantiate(&schemas[chosen_idx], &state, cfg, &mut rng, &mut alloc);
            state = predict(&state, &chosen).next_state;
        }
    }
}

#[test]
fn restart_direct_stopped_and_suspended_uuid_rotation_and_batch_selection_vs_partial_reboot() {
    use multipass_pbt::adapter::{MultipassAdapter, SimulatedAdapter};
    use multipass_pbt::generation::coverage::{BootTransitionKind, CoverageAtom, transition_atoms};
    use multipass_pbt::model::CommandFamily;
    use multipass_pbt::runner::{RunnerOptions, TestRunner};

    let cfg = ModelConfig::default();

    // 1. Direct `launch -> suspend -> restart` (rotates UUID) vs. `launch -> suspend -> start` (preserves UUID)
    {
        let mut sim_restart = SimulatedAdapter::new(None);
        sim_restart.reset(&cfg).unwrap();
        let launch = MultipassAction::Launch {
            vm: "pbt-v1".into(),
            spec: std_spec(),
        };
        let mut st = predict(&MultipassState::new(), &launch).next_state;
        sim_restart.execute(&launch, &cfg).unwrap();
        let uuid_launch =
            sim_restart.observe(&st, &cfg).unwrap().raw.raw_boot_ids["pbt-v1"].clone();

        let suspend = MultipassAction::Suspend {
            targets: TargetSelector::Names(vec!["pbt-v1".into()]),
        };
        st = predict(&st, &suspend).next_state;
        sim_restart.execute(&suspend, &cfg).unwrap();

        let mut sim_start = sim_restart.clone();
        let st_before = st.clone();

        // Branch A: `restart` without `--running-only` on `Suspended` -> fresh UUID & era 2!
        let restart = MultipassAction::Restart {
            targets: TargetSelector::Names(vec!["pbt-v1".into()]),
            running_only: false,
        };
        let pred_restart = predict(&st_before, &restart);
        assert_eq!(pred_restart.outcome, ExpectedOutcome::Success);
        assert_eq!(pred_restart.next_state.vms["pbt-v1"].boot_era, 2);
        sim_restart.execute(&restart, &cfg).unwrap();
        let uuid_after_restart = sim_restart
            .observe(&pred_restart.next_state, &cfg)
            .unwrap()
            .raw
            .raw_boot_ids["pbt-v1"]
            .clone();
        assert_ne!(
            uuid_after_restart, uuid_launch,
            "`launch -> suspend -> restart` must rotate guest boot_id"
        );
        let restart_atoms = transition_atoms(
            &st_before,
            &restart,
            pred_restart.outcome,
            &pred_restart.next_state,
        );
        assert!(restart_atoms.contains(&CoverageAtom::BootTransition(
            BootTransitionKind::RestartSuspendedRotation
        )));

        // Branch B: `start` on `Suspended` -> preserves exact pre-suspend UUID & era 1!
        let start = MultipassAction::Start {
            targets: TargetSelector::Names(vec!["pbt-v1".into()]),
        };
        let pred_start = predict(&st_before, &start);
        assert_eq!(pred_start.outcome, ExpectedOutcome::Success);
        assert_eq!(pred_start.next_state.vms["pbt-v1"].boot_era, 1);
        sim_start.execute(&start, &cfg).unwrap();
        let uuid_after_start = sim_start
            .observe(&pred_start.next_state, &cfg)
            .unwrap()
            .raw
            .raw_boot_ids["pbt-v1"]
            .clone();
        assert_eq!(
            uuid_after_start, uuid_launch,
            "`launch -> suspend -> start` must preserve guest boot_id"
        );
        let start_atoms = transition_atoms(
            &st_before,
            &start,
            pred_start.outcome,
            &pred_start.next_state,
        );
        assert!(start_atoms.contains(&CoverageAtom::BootTransition(
            BootTransitionKind::SuspendResumePreservation
        )));
    }

    // 2. Direct `launch -> stop -> restart` (without `--running-only`) -> fresh UUID relative to pre-stop!
    {
        let mut sim = SimulatedAdapter::new(None);
        sim.reset(&cfg).unwrap();
        let launch = MultipassAction::Launch {
            vm: "pbt-v1".into(),
            spec: std_spec(),
        };
        let mut st = predict(&MultipassState::new(), &launch).next_state;
        sim.execute(&launch, &cfg).unwrap();
        let uuid_before_stop = sim.observe(&st, &cfg).unwrap().raw.raw_boot_ids["pbt-v1"].clone();

        let stop = MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-v1".into()]),
            force: false,
        };
        st = predict(&st, &stop).next_state;
        sim.execute(&stop, &cfg).unwrap();

        let restart = MultipassAction::Restart {
            targets: TargetSelector::Names(vec!["pbt-v1".into()]),
            running_only: false,
        };
        let pred_restart = predict(&st, &restart);
        assert_eq!(pred_restart.outcome, ExpectedOutcome::Success);
        assert_eq!(pred_restart.next_state.vms["pbt-v1"].boot_era, 2);
        sim.execute(&restart, &cfg).unwrap();
        let uuid_after_restart = sim
            .observe(&pred_restart.next_state, &cfg)
            .unwrap()
            .raw
            .raw_boot_ids["pbt-v1"]
            .clone();
        assert_ne!(uuid_after_restart, uuid_before_stop);
        let atoms = transition_atoms(
            &st,
            &restart,
            pred_restart.outcome,
            &pred_restart.next_state,
        );
        assert!(atoms.contains(&CoverageAtom::BootTransition(
            BootTransitionKind::RestartStoppedColdBoot
        )));
    }

    // 3. Paired batch tests: `[running, missing]` (atomic MissingInstance, 0 reboots) vs.
    //    `--running-only [running, stopped]` (InvalidLifecycleState, running target rotates UUID!)
    {
        let mut sim = SimulatedAdapter::new(None);
        sim.reset(&cfg).unwrap();
        let mut st = MultipassState::new();
        for vm in ["pbt-run", "pbt-stop"] {
            let act = MultipassAction::Launch {
                vm: vm.into(),
                spec: std_spec(),
            };
            st = predict(&st, &act).next_state;
            sim.execute(&act, &cfg).unwrap();
        }
        let stop_second = MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["pbt-stop".into()]),
            force: false,
        };
        st = predict(&st, &stop_second).next_state;
        sim.execute(&stop_second, &cfg).unwrap();

        let uuid_run_initial = sim.observe(&st, &cfg).unwrap().raw.raw_boot_ids["pbt-run"].clone();

        // Case A: `[pbt-run, pbt-missing]` (both `running_only: false` and `true`)
        for ro in [false, true] {
            let missing_batch = MultipassAction::Restart {
                targets: TargetSelector::Names(vec!["pbt-run".into(), "pbt-missing".into()]),
                running_only: ro,
            };
            let pred = predict(&st, &missing_batch);
            assert_eq!(
                pred.outcome,
                ExpectedOutcome::Rejected(RejectionKind::MissingInstance)
            );
            assert_eq!(pred.next_state, st);
            let receipt = sim.execute(&missing_batch, &cfg).unwrap();
            assert_eq!(
                receipt.outcome,
                ActualOutcome::Rejected(RejectionKind::MissingInstance)
            );
            let uuid_after = sim.observe(&st, &cfg).unwrap().raw.raw_boot_ids["pbt-run"].clone();
            assert_eq!(
                uuid_after, uuid_run_initial,
                "atomic missing-target rejection must not rotate running target UUID"
            );
            let atoms = transition_atoms(&st, &missing_batch, pred.outcome, &pred.next_state);
            assert!(
                !atoms
                    .iter()
                    .any(|a| matches!(a, CoverageAtom::BootTransition(_))),
                "failed selection must not credit any BootTransition atom"
            );
        }

        // Case B: `--running-only [pbt-run, pbt-stop]`
        let partial_ro = MultipassAction::Restart {
            targets: TargetSelector::Names(vec!["pbt-run".into(), "pbt-stop".into()]),
            running_only: true,
        };
        let pred_ro = predict(&st, &partial_ro);
        assert_eq!(
            pred_ro.outcome,
            ExpectedOutcome::Rejected(RejectionKind::InvalidLifecycleState)
        );
        assert_eq!(pred_ro.next_state.vms["pbt-run"].boot_era, 2);
        assert_eq!(
            pred_ro.next_state.vms["pbt-stop"].lifecycle,
            LifecycleState::Stopped
        );

        let receipt_ro = sim.execute(&partial_ro, &cfg).unwrap();
        assert_eq!(
            receipt_ro.outcome,
            ActualOutcome::Rejected(RejectionKind::InvalidLifecycleState)
        );
        let obs_ro = sim.observe(&pred_ro.next_state, &cfg).unwrap().raw;
        assert_ne!(
            obs_ro.raw_boot_ids["pbt-run"], uuid_run_initial,
            "running target in `--running-only` batch must rotate UUID despite overall rejection"
        );
        assert!(!obs_ro.raw_boot_ids.contains_key("pbt-stop"));
        assert_eq!(obs_ro.list_entries["pbt-stop"].state, "Stopped");

        let atoms_ro = transition_atoms(&st, &partial_ro, pred_ro.outcome, &pred_ro.next_state);
        let boot_atoms: Vec<_> = atoms_ro
            .iter()
            .filter(|a| matches!(a, CoverageAtom::BootTransition(_)))
            .collect();
        assert_eq!(
            boot_atoms,
            vec![&CoverageAtom::BootTransition(
                BootTransitionKind::RestartRunningRotation
            )]
        );

        // Verify `TestRunner::run_actions` agrees end-to-end on this partial-reboot step!
        let full_trace = TestRunner::run_actions(
            &mut SimulatedAdapter::new(None),
            &cfg,
            &[
                MultipassAction::Launch {
                    vm: "pbt-run".into(),
                    spec: std_spec(),
                },
                MultipassAction::Launch {
                    vm: "pbt-stop".into(),
                    spec: std_spec(),
                },
                stop_second,
                partial_ro,
            ],
            &RunnerOptions::default(),
        )
        .unwrap();
        assert_eq!(full_trace.steps[3].action.family(), CommandFamily::Restart);
        assert!(full_trace.steps[3].passed);
    }

    // 4. Scoped `Instance '<name>' is not running` stderr classification
    assert_eq!(
        classify_command_output(
            "multipass restart --running-only pbt-vm1",
            Some(1),
            "",
            "restart failed: Instance 'pbt-vm1' is not running\n"
        )
        .unwrap(),
        ActualOutcome::Rejected(RejectionKind::InvalidLifecycleState)
    );
    assert!(matches!(
        classify_command_output(
            "multipass restart pbt-vm1",
            Some(1),
            "",
            "error: multipassd service is not running\n"
        )
        .unwrap(),
        ActualOutcome::UnclassifiedFailure { exit_code: 1, .. }
    ));
    assert!(matches!(
        classify_command_output(
            "multipass restart pbt-vm1",
            Some(1),
            "instance 'pbt-vm1' is healthy; helper 'agent' is not running\n",
            ""
        )
        .unwrap(),
        ActualOutcome::UnclassifiedFailure { exit_code: 1, .. }
    ));
}

#[test]
fn restore_error_precedence_spec_rollback_uuid_preservation_and_branching_trees() {
    use multipass_pbt::adapter::{MultipassAdapter, SimulatedAdapter};
    use multipass_pbt::generation::coverage::{CoverageAtom, SnapshotPosition, transition_atoms};
    use multipass_pbt::model::{SnapshotState, VmState};
    use multipass_pbt::runner::{RunnerOptions, TestRunner};

    let cfg = ModelConfig::default();

    // 1. Rejected `Restore` on `Running` and `Suspended -> Start` preserves exact guest UUID,
    //    plus 4-step `Daemon::restore` error precedence!
    let mut sim = SimulatedAdapter::new(None);
    sim.reset(&cfg).unwrap();
    let mut st = MultipassState::new();

    // MissingInstance precedes everything (even `!destructive`)
    let r_missing_vm = MultipassAction::Restore {
        vm: "pbt-missing".into(),
        snapshot: "s1".into(),
        destructive: false,
    };
    assert_eq!(
        predict(&st, &r_missing_vm).outcome,
        ExpectedOutcome::Rejected(RejectionKind::MissingInstance)
    );

    let launch = MultipassAction::Launch {
        vm: "pbt-v1".into(),
        spec: std_spec(),
    };
    st = predict(&st, &launch).next_state;
    sim.execute(&launch, &cfg).unwrap();

    // MissingSnapshot precedes `lifecycle != Stopped` and `!destructive`!
    let r_missing_snap_while_running = MultipassAction::Restore {
        vm: "pbt-v1".into(),
        snapshot: "no-such-snap".into(),
        destructive: false,
    };
    assert_eq!(
        predict(&st, &r_missing_snap_while_running).outcome,
        ExpectedOutcome::Rejected(RejectionKind::MissingSnapshot)
    );

    // Take `s1` via `--restart` so `pbt-v1` is `Running` AND owns existing snapshot `s1`!
    let snap_restart = MultipassAction::Snapshot {
        vm: "pbt-v1".into(),
        name: Some("s1".into()),
        comment: None,
        restart: true,
    };
    st = predict(&st, &snap_restart).next_state;
    sim.execute(&snap_restart, &cfg).unwrap();
    let uuid_running = sim.observe(&st, &cfg).unwrap().raw.raw_boot_ids["pbt-v1"].clone();

    // InvalidLifecycleState precedes `!destructive` on Running VM with existing `s1`!
    let r_running_non_dest = MultipassAction::Restore {
        vm: "pbt-v1".into(),
        snapshot: "s1".into(),
        destructive: false,
    };
    assert_eq!(
        predict(&st, &r_running_non_dest).outcome,
        ExpectedOutcome::Rejected(RejectionKind::InvalidLifecycleState)
    );

    // Rejected `restore --destructive pbt-v1.s1` on `Running` preserves `uuid_running`!
    let r_running_dest = MultipassAction::Restore {
        vm: "pbt-v1".into(),
        snapshot: "s1".into(),
        destructive: true,
    };
    assert_eq!(
        sim.execute(&r_running_dest, &cfg).unwrap().outcome,
        ActualOutcome::Rejected(RejectionKind::InvalidLifecycleState)
    );
    assert_eq!(
        sim.observe(&st, &cfg).unwrap().raw.raw_boot_ids["pbt-v1"],
        uuid_running,
        "rejected Restore on Running VM must preserve active boot_id"
    );

    // Suspend `pbt-v1`, reject `restore --destructive pbt-v1.s1` on `Suspended`, then `Start` -> preserves `uuid_running`!
    let suspend = MultipassAction::Suspend {
        targets: TargetSelector::Names(vec!["pbt-v1".into()]),
    };
    st = predict(&st, &suspend).next_state;
    sim.execute(&suspend, &cfg).unwrap();
    assert_eq!(
        sim.execute(&r_running_dest, &cfg).unwrap().outcome,
        ActualOutcome::Rejected(RejectionKind::InvalidLifecycleState)
    );
    let start = MultipassAction::Start {
        targets: TargetSelector::Names(vec!["pbt-v1".into()]),
    };
    st = predict(&st, &start).next_state;
    sim.execute(&start, &cfg).unwrap();
    assert_eq!(
        sim.observe(&st, &cfg).unwrap().raw.raw_boot_ids["pbt-v1"],
        uuid_running,
        "rejected Restore on Suspended VM followed by Start must preserve pre-suspend boot_id"
    );

    // Stop `pbt-v1` (note `dirty_since_snapshot == true` because `pbt-v1` ran after `s1`!)
    let stop = MultipassAction::Stop {
        targets: TargetSelector::Names(vec!["pbt-v1".into()]),
        force: false,
    };
    st = predict(&st, &stop).next_state;
    assert_eq!(
        predict(&st, &r_running_non_dest).outcome,
        ExpectedOutcome::Rejected(RejectionKind::ConfirmationUnavailable)
    );

    // Post-boot restore of `s1` is `Valid` (`was_dirty_before_restore == true`), then immediate
    // second restore of `s1` is `Idempotent` (`next_state == state`)!
    let pred_r1 = predict(&st, &r_running_dest);
    assert_eq!(pred_r1.outcome, ExpectedOutcome::Success);
    assert_ne!(pred_r1.next_state, st);
    let r1_atoms = transition_atoms(&st, &r_running_dest, pred_r1.outcome, &pred_r1.next_state);
    assert!(r1_atoms.contains(&CoverageAtom::SnapshotRestore {
        position: SnapshotPosition::IsolatedRoot,
        rewound_head: false,
        was_dirty_before_restore: true,
    }));
    st = pred_r1.next_state;

    let pred_r2 = predict(&st, &r_running_dest);
    assert_eq!(pred_r2.outcome, ExpectedOutcome::Success);
    assert_eq!(
        pred_r2.next_state, st,
        "back-to-back Restore of active clean snapshot must be Idempotent"
    );

    // Branching snapshot tree: take `s2` (`parent = s1`), restore `s1` (`rewound_head = true`),
    // take `s3` -> `s1.children == {"s2", "s3"}` and `SnapshotBranchCreated` emitted!
    st = predict(
        &st,
        &MultipassAction::Snapshot {
            vm: "pbt-v1".into(),
            name: Some("s2".into()),
            comment: None,
            restart: false,
        },
    )
    .next_state;
    let pred_rewind = predict(&st, &r_running_dest);
    let rewind_atoms = transition_atoms(
        &st,
        &r_running_dest,
        pred_rewind.outcome,
        &pred_rewind.next_state,
    );
    assert!(rewind_atoms.contains(&CoverageAtom::SnapshotRestore {
        position: SnapshotPosition::RootWithChildren,
        rewound_head: true,
        was_dirty_before_restore: false,
    }));
    st = pred_rewind.next_state;

    let take_s3 = MultipassAction::Snapshot {
        vm: "pbt-v1".into(),
        name: Some("s3".into()),
        comment: None,
        restart: false,
    };
    let pred_s3 = predict(&st, &take_s3);
    let s3_atoms = transition_atoms(&st, &take_s3, pred_s3.outcome, &pred_s3.next_state);
    assert!(s3_atoms.contains(&CoverageAtom::SnapshotBranchCreated));
    st = pred_s3.next_state;
    assert_eq!(
        st.vms["pbt-v1"].children_of("s1"),
        BTreeSet::from(["s2".to_string(), "s3".to_string()])
    );

    // Deleting `s1` reparents BOTH children `s2` and `s3` to `None`!
    st = predict(
        &st,
        &MultipassAction::DeleteSnapshot {
            vm: "pbt-v1".into(),
            snapshot: "s1".into(),
            force: true,
        },
    )
    .next_state;
    assert_eq!(st.vms["pbt-v1"].snapshots["s2"].parent, None);
    assert_eq!(st.vms["pbt-v1"].snapshots["s3"].parent, None);

    // Verify `TestRunner::run_actions` passes the rejected-restore + branching sequence end-to-end!
    let e2e = TestRunner::run_actions(
        &mut SimulatedAdapter::new(None),
        &cfg,
        &[
            MultipassAction::Launch {
                vm: "pbt-v1".into(),
                spec: std_spec(),
            },
            MultipassAction::Snapshot {
                vm: "pbt-v1".into(),
                name: Some("s1".into()),
                comment: None,
                restart: true,
            },
            r_running_dest.clone(),
            MultipassAction::Suspend {
                targets: TargetSelector::Names(vec!["pbt-v1".into()]),
            },
            r_running_dest.clone(),
            MultipassAction::Start {
                targets: TargetSelector::Names(vec!["pbt-v1".into()]),
            },
            MultipassAction::Stop {
                targets: TargetSelector::Names(vec!["pbt-v1".into()]),
                force: false,
            },
            MultipassAction::Snapshot {
                vm: "pbt-v1".into(),
                name: Some("s2".into()),
                comment: None,
                restart: false,
            },
            r_running_dest,
            take_s3,
        ],
        &RunnerOptions::default(),
    )
    .unwrap();
    assert!(e2e.steps.iter().all(|step| step.passed));

    // 2. Constructed `vm.spec != snap.spec` restoration test + `MismatchKind::FormattedResource` check
    let old_snap_spec = ResourceSpec {
        cpus: 1,
        memory_mib: 768,
        disk_mib: 5120,
    };
    let current_vm_spec = ResourceSpec {
        cpus: 4,
        memory_mib: 2048,
        disk_mib: 10240,
    };
    let mut constructed_vm = VmState::new_launched(current_vm_spec);
    constructed_vm.lifecycle = LifecycleState::Stopped;
    constructed_vm.dirty_since_snapshot = false;
    constructed_vm.head_snapshot = Some("s1".into());
    constructed_vm.total_snapshots_taken = 1;
    constructed_vm.snapshots.insert(
        "s1".into(),
        SnapshotState {
            name: "s1".into(),
            parent: None,
            comment: String::new(),
            spec: old_snap_spec.clone(),
        },
    );
    let mut constructed_state = MultipassState::new();
    constructed_state
        .vms
        .insert("pbt-spec".into(), constructed_vm);

    let restore_spec_pred = predict(
        &constructed_state,
        &MultipassAction::Restore {
            vm: "pbt-spec".into(),
            snapshot: "s1".into(),
            destructive: true,
        },
    );
    assert_eq!(restore_spec_pred.outcome, ExpectedOutcome::Success);
    assert_eq!(
        restore_spec_pred.next_state.vms["pbt-spec"].spec,
        old_snap_spec
    );

    // Feed stale `(4, 2.0GiB, 10.0GiB)` settings to `compare_observation` and assert all three
    // `MismatchKind::FormattedResource` subjects fire!
    let stale_raw = RawObservation {
        list_entries: BTreeMap::from([(
            "pbt-spec".into(),
            ListEntryObs {
                state: "Stopped".into(),
                ipv4: Vec::new(),
            },
        )]),
        info_entries: BTreeMap::from([(
            "pbt-spec".into(),
            InfoEntryObs {
                state: "Stopped".into(),
                snapshot_count: Some(1),
                cpu_count: String::new(),
                ipv4: Vec::new(),
                memory_total_bytes: None,
            },
        )]),
        deleted_info_missing: BTreeMap::new(),
        resource_settings: BTreeMap::from([(
            "pbt-spec".into(),
            ResourceSettingsObs {
                cpus: "4".into(),
                memory: "2.0GiB".into(),
                disk: "10.0GiB".into(),
            },
        )]),
        snapshots_short: BTreeMap::from([(
            "pbt-spec".into(),
            BTreeMap::from([("s1".into(), (String::new(), String::new()))]),
        )]),
        snapshots_detailed: BTreeMap::from([(
            "pbt-spec".into(),
            BTreeMap::from([(
                "s1".into(),
                DetailedSnapshotObs {
                    parent: String::new(),
                    comment: String::new(),
                    children: BTreeSet::new(),
                    cpu_count: "1".into(),
                    memory_size: "768.0MiB".into(),
                    disk_space: "5.0GiB".into(),
                },
            )]),
        )]),
        raw_boot_ids: BTreeMap::new(),
    };
    let mut checker = BootIdentityChecker::new();
    let mismatches = compare_observation(
        &restore_spec_pred.next_state,
        &cfg,
        &stale_raw,
        &mut checker,
    );
    let resource_subjects: BTreeSet<String> = mismatches
        .iter()
        .filter(|m| m.kind == MismatchKind::FormattedResource)
        .map(|m| m.subject.clone())
        .collect();
    assert_eq!(
        resource_subjects,
        BTreeSet::from([
            "local.pbt-spec.cpus".to_string(),
            "local.pbt-spec.memory (formatted)".to_string(),
            "local.pbt-spec.disk (formatted)".to_string(),
        ])
    );
}

#[test]
fn clone_error_precedence_monotonic_counter_snapshots_lifecycle_hostname_and_classifier() {
    use multipass_pbt::model::is_valid_hostname;

    let default_spec = std_spec();

    // 1. Shorthand parser & to_cli_args round-trip.
    let auto_clone = MultipassAction::parse_flexible("clone vm1", &default_spec).unwrap();
    assert_eq!(
        auto_clone,
        MultipassAction::Clone {
            source: "vm1".into(),
            name: None,
        }
    );
    assert_eq!(auto_clone.to_cli_args("noble"), vec!["clone", "vm1"]);

    let named_clone =
        MultipassAction::parse_flexible("multipass clone --name vm2 vm1", &default_spec).unwrap();
    assert_eq!(
        named_clone,
        MultipassAction::Clone {
            source: "vm1".into(),
            name: Some("vm2".into()),
        }
    );
    assert_eq!(
        named_clone.to_cli_args("noble"),
        vec!["clone", "vm1", "--name", "vm2"]
    );

    // 2. Exact 4-step error precedence (`MissingInstance` > `InvalidLifecycleState` > `InvalidResources` > `NameAlreadyExists`).
    let mut st = MultipassState::new();
    // Step 1: Missing source precedes invalid destination name.
    assert_eq!(
        predict(
            &st,
            &MultipassAction::Clone {
                source: "ghost".into(),
                name: Some("9bad-".into()),
            }
        )
        .outcome,
        ExpectedOutcome::Rejected(RejectionKind::MissingInstance)
    );

    // Launch `vm1` (Running) and take a snapshot via `--restart`.
    st = predict(
        &st,
        &MultipassAction::Launch {
            vm: "vm1".into(),
            spec: default_spec.clone(),
        },
    )
    .next_state;
    st = predict(
        &st,
        &MultipassAction::Snapshot {
            vm: "vm1".into(),
            name: Some("s1".into()),
            comment: None,
            restart: true,
        },
    )
    .next_state;

    // Step 2: Running source precedes invalid or duplicate destination name!
    assert_eq!(
        predict(
            &st,
            &MultipassAction::Clone {
                source: "vm1".into(),
                name: Some("9bad-".into()),
            }
        )
        .outcome,
        ExpectedOutcome::Rejected(RejectionKind::InvalidLifecycleState)
    );
    assert_eq!(
        predict(
            &st,
            &MultipassAction::Clone {
                source: "vm1".into(),
                name: Some("vm1".into()),
            }
        )
        .outcome,
        ExpectedOutcome::Rejected(RejectionKind::InvalidLifecycleState)
    );

    // Stop `vm1`: now invalid name -> InvalidResources, duplicate name -> NameAlreadyExists.
    st = predict(
        &st,
        &MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm1".into()]),
            force: false,
        },
    )
    .next_state;
    assert_eq!(
        predict(
            &st,
            &MultipassAction::Clone {
                source: "vm1".into(),
                name: Some("9bad-".into()),
            }
        )
        .outcome,
        ExpectedOutcome::Rejected(RejectionKind::InvalidResources)
    );
    assert_eq!(
        predict(
            &st,
            &MultipassAction::Clone {
                source: "vm1".into(),
                name: Some("vm1".into()),
            }
        )
        .outcome,
        ExpectedOutcome::Rejected(RejectionKind::NameAlreadyExists)
    );

    // 3. Explicit clone increments `clone_count` (0 -> 1); clone starts Stopped with 0 snapshots,
    //    `boot_era == 0`, `clone_count == 0`, and inherited spec.
    let pred_c1 = predict(
        &st,
        &MultipassAction::Clone {
            source: "vm1".into(),
            name: Some("custom-c1".into()),
        },
    );
    assert_eq!(pred_c1.outcome, ExpectedOutcome::Success);
    st = pred_c1.next_state;
    assert_eq!(st.vms["vm1"].clone_count, 1);
    let c1 = &st.vms["custom-c1"];
    assert_eq!(c1.lifecycle, LifecycleState::Stopped);
    assert_eq!(c1.spec, default_spec);
    assert!(c1.snapshots.is_empty());
    assert_eq!(c1.head_snapshot, None);
    assert_eq!(c1.total_snapshots_taken, 0);
    assert_eq!(c1.clone_count, 0);
    assert_eq!(c1.boot_era, 0);

    // 4. Subsequent auto-clone creates `vm1-clone2` (monotonic counter!), and starting it is cold boot (`boot_era = 1`).
    let pred_auto = predict(
        &st,
        &MultipassAction::Clone {
            source: "vm1".into(),
            name: None,
        },
    );
    assert_eq!(pred_auto.outcome, ExpectedOutcome::Success);
    st = pred_auto.next_state;
    assert!(st.vms.contains_key("vm1-clone2"));
    assert_eq!(st.vms["vm1"].clone_count, 2);

    let pred_start = predict(
        &st,
        &MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm1-clone2".into()]),
        },
    );
    assert_eq!(pred_start.outcome, ExpectedOutcome::Success);
    assert_eq!(pred_start.next_state.vms["vm1-clone2"].boot_era, 1);

    // 5. Daemon hostname parity (no 63-char cap) across `launch`, `snapshot`, and `clone`.
    let long_name = format!("a{}", "b".repeat(70));
    assert!(is_valid_hostname(&long_name));
    let long_launch = predict(
        &MultipassState::new(),
        &MultipassAction::Launch {
            vm: long_name.clone(),
            spec: default_spec,
        },
    );
    assert_eq!(long_launch.outcome, ExpectedOutcome::Success);
    let long_stopped = predict(
        &long_launch.next_state,
        &MultipassAction::Stop {
            targets: TargetSelector::Names(vec![long_name.clone()]),
            force: false,
        },
    )
    .next_state;
    let long_snap = predict(
        &long_stopped,
        &MultipassAction::Snapshot {
            vm: long_name.clone(),
            name: Some(long_name.clone()),
            comment: None,
            restart: false,
        },
    );
    assert_eq!(long_snap.outcome, ExpectedOutcome::Success);
    let long_clone = predict(
        &long_snap.next_state,
        &MultipassAction::Clone {
            source: long_name.clone(),
            name: None,
        },
    );
    assert_eq!(long_clone.outcome, ExpectedOutcome::Success);
    assert!(
        long_clone
            .next_state
            .vms
            .contains_key(&format!("{long_name}-clone1"))
    );

    // 6. Line-prefix clone diagnostic classifier regressions (both directions).
    assert_eq!(
        classify_command_output(
            "multipass clone vm1 --name 'already exists'",
            Some(2),
            "",
            "clone failed: Invalid destination instance name: already exists\n"
        )
        .unwrap(),
        ActualOutcome::Rejected(RejectionKind::InvalidResources)
    );
    assert_eq!(
        classify_command_output(
            "multipass clone vm1 --name 'does not exist'",
            Some(2),
            "",
            "clone failed: Invalid destination instance name: does not exist\n"
        )
        .unwrap(),
        ActualOutcome::Rejected(RejectionKind::InvalidResources)
    );
    assert_eq!(
        classify_command_output(
            "multipass clone 'can only clone stopped instances'",
            Some(2),
            "",
            "clone failed: instance \"can only clone stopped instances\" does not exist\n"
        )
        .unwrap(),
        ActualOutcome::Rejected(RejectionKind::MissingInstance)
    );
    assert_eq!(
        classify_command_output(
            "multipass clone vm1",
            Some(2),
            "",
            "clone failed: Multipass can only clone stopped instances.\n"
        )
        .unwrap(),
        ActualOutcome::Rejected(RejectionKind::InvalidLifecycleState)
    );
}
