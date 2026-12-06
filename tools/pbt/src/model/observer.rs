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

use crate::model::state::{LifecycleState, ModelConfig, MultipassState};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedSnapshotObs {
    pub parent: String,
    pub comment: String,
    pub children: BTreeSet<String>,
    pub formatted_cpus: String,
    pub formatted_memory: String,
    pub formatted_disk: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedInstanceObs {
    pub lifecycle: LifecycleState,
    pub expect_ipv4_non_empty: bool,
    pub expected_info_cpu_count: String,
    pub expect_info_memory_populated: bool,
    pub formatted_cpus: String,
    pub formatted_memory: String,
    pub formatted_disk: String,
    pub snapshot_count: usize,
    pub snapshots: BTreeMap<String, ExpectedSnapshotObs>,
    pub expected_boot_era_when_running: Option<u64>,
}

/// Complete observable projection predicted from a `MultipassState`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedObservable {
    pub instances: BTreeMap<String, ExpectedInstanceObs>,
    pub deleted_vms: BTreeSet<String>,
}

pub fn project_observable(state: &MultipassState) -> ExpectedObservable {
    let mut instances = BTreeMap::new();

    for (name, vm) in &state.vms {
        let is_running = vm.lifecycle == LifecycleState::Running;
        let mut snapshots = BTreeMap::new();
        for (snap_name, snap) in &vm.snapshots {
            snapshots.insert(
                snap_name.clone(),
                ExpectedSnapshotObs {
                    parent: snap.parent.clone().unwrap_or_default(),
                    comment: snap.comment.clone(),
                    children: vm.children_of(snap_name),
                    formatted_cpus: snap.spec.formatted_cpus(),
                    formatted_memory: snap.spec.formatted_memory(),
                    formatted_disk: snap.spec.formatted_disk(),
                },
            );
        }

        instances.insert(
            name.clone(),
            ExpectedInstanceObs {
                lifecycle: vm.lifecycle,
                expect_ipv4_non_empty: is_running,
                expected_info_cpu_count: if is_running {
                    vm.spec.formatted_cpus()
                } else {
                    String::new()
                },
                expect_info_memory_populated: is_running,
                formatted_cpus: vm.spec.formatted_cpus(),
                formatted_memory: vm.spec.formatted_memory(),
                formatted_disk: vm.spec.formatted_disk(),
                snapshot_count: vm.snapshots.len(),
                snapshots,
                expected_boot_era_when_running: is_running.then_some(vm.boot_era),
            },
        );
    }

    ExpectedObservable {
        instances,
        deleted_vms: state.deleted_vms.clone(),
    }
}

/// Entry observed from `multipass list --format=json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListEntryObs {
    pub state: String,
    pub ipv4: Vec<String>,
}

/// Entry observed from `multipass info --format=json <vms...>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InfoEntryObs {
    pub state: String,
    pub snapshot_count: Option<usize>,
    pub cpu_count: String,
    pub ipv4: Vec<String>,
    pub memory_total_bytes: Option<u64>,
}

/// Formatted values observed from `multipass get local.<vm>.{cpus,memory,disk}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceSettingsObs {
    pub cpus: String,
    pub memory: String,
    pub disk: String,
}

/// Entry observed from `multipass info --snapshots --format=json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetailedSnapshotObs {
    pub parent: String,
    pub comment: String,
    pub children: BTreeSet<String>,
    pub cpu_count: String,
    pub memory_size: String,
    pub disk_space: String,
}

pub type SnapshotsShortMap = BTreeMap<String, BTreeMap<String, (String, String)>>;
pub type SnapshotsDetailedMap = BTreeMap<String, BTreeMap<String, DetailedSnapshotObs>>;

/// Raw, uninterpreted observations collected from an adapter (CLI, Simulator, or saved trace).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawObservation {
    /// Keyed by instance name from `multipass list --format=json`.
    pub list_entries: BTreeMap<String, ListEntryObs>,
    /// Keyed by instance name from `multipass info --format=json <present_vms...>`.
    pub info_entries: BTreeMap<String, InfoEntryObs>,
    /// For each `deleted_vm`, `true` iff `multipass info <deleted_vm>` was rejected as missing.
    pub deleted_info_missing: BTreeMap<String, bool>,
    /// Keyed by instance name from `multipass get local.<vm>.{cpus,memory,disk}`.
    pub resource_settings: BTreeMap<String, ResourceSettingsObs>,
    /// From `multipass snapshots --format=json`: `vm -> snap -> (parent, comment)`.
    pub snapshots_short: SnapshotsShortMap,
    /// From `multipass info --snapshots --format=json`: `vm -> snap -> details`.
    pub snapshots_detailed: SnapshotsDetailedMap,
    /// Raw kernel `/proc/sys/kernel/random/boot_id` UUIDs for running instances.
    pub raw_boot_ids: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BootIdentityReason {
    /// Running VM had no observed `boot_id` or an empty string.
    MissingOrEmpty,
    /// Same `boot_era` (e.g. `suspend -> start` or idempotent `start`) changed `boot_id`.
    ChangedWithinSameEra,
    /// New `boot_era` (e.g. `stop -> start` or `snapshot --restart`) reused an earlier era's `boot_id`.
    ReusedAcrossEras,
}

impl fmt::Display for BootIdentityReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MismatchKind {
    MissingInstance,
    UnexpectedInstance,
    DeletedInstanceStillPresent,
    LifecycleState,
    Ipv4Liveness,
    InfoRuntimeField,
    FormattedResource,
    SnapshotCount,
    SnapshotSet,
    SnapshotMetadata,
    SnapshotChildrenTree,
    SnapshotResourceSpec,
    BootIdentity(BootIdentityReason),
}

impl fmt::Display for MismatchKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mismatch {
    pub kind: MismatchKind,
    pub subject: String,
    pub expected: String,
    pub actual: String,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] {}: expected {}, got {}",
            self.kind, self.subject, self.expected, self.actual
        )
    }
}

/// Backend-agnostic relational checker verifying `boot_era` equivalence classes against
/// raw kernel `boot_id` UUIDs (`same era => identical UUID`, `new era => unseen UUID`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootIdentityChecker {
    /// Maps `vm_name -> (boot_era -> observed_boot_uuid)`.
    vm_era_uuids: BTreeMap<String, BTreeMap<u64, String>>,
}

impl BootIdentityChecker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn recorded_uuid(&self, vm: &str, era: u64) -> Option<&str> {
        self.vm_era_uuids
            .get(vm)
            .and_then(|eras| eras.get(&era))
            .map(String::as_str)
    }

    /// Validates raw `boot_id` observations against `state` and records newly seen eras.
    pub fn verify_and_record(
        &mut self,
        state: &MultipassState,
        raw_boot_ids: &BTreeMap<String, String>,
        mismatches: &mut Vec<Mismatch>,
    ) {
        // Clear histories of instances that are no longer active.
        self.vm_era_uuids
            .retain(|vm_name, _| state.vms.contains_key(vm_name));

        for (vm_name, vm_state) in &state.vms {
            if vm_state.lifecycle != LifecycleState::Running {
                continue;
            }
            let Some(observed_uuid) = raw_boot_ids.get(vm_name).map(|s| s.trim()) else {
                mismatches.push(Mismatch {
                    kind: MismatchKind::BootIdentity(BootIdentityReason::MissingOrEmpty),
                    subject: format!("{vm_name}.boot_id"),
                    expected: format!("non-empty boot_id for boot_era {}", vm_state.boot_era),
                    actual: "<missing>".to_string(),
                });
                continue;
            };

            if observed_uuid.is_empty() {
                mismatches.push(Mismatch {
                    kind: MismatchKind::BootIdentity(BootIdentityReason::MissingOrEmpty),
                    subject: format!("{vm_name}.boot_id"),
                    expected: format!("non-empty boot_id for boot_era {}", vm_state.boot_era),
                    actual: "\"\"".to_string(),
                });
                continue;
            }

            let eras = self.vm_era_uuids.entry(vm_name.clone()).or_default();
            if let Some(previous_uuid_for_same_era) = eras.get(&vm_state.boot_era) {
                if previous_uuid_for_same_era != observed_uuid {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::BootIdentity(BootIdentityReason::ChangedWithinSameEra),
                        subject: format!("{vm_name}.boot_id (era {})", vm_state.boot_era),
                        expected: format!(
                            "preserved boot_id '{previous_uuid_for_same_era}' across era {}",
                            vm_state.boot_era
                        ),
                        actual: format!("changed to '{observed_uuid}'"),
                    });
                }
            } else {
                // Fresh era: must NOT match any UUID seen in an earlier era for this VM!
                if let Some((old_era, _)) = eras
                    .iter()
                    .find(|(_, old_uuid)| old_uuid.as_str() == observed_uuid)
                {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::BootIdentity(BootIdentityReason::ReusedAcrossEras),
                        subject: format!("{vm_name}.boot_id (era {})", vm_state.boot_era),
                        expected: format!(
                            "fresh boot_id distinct from era {old_era} ('{observed_uuid}')"
                        ),
                        actual: format!("reused boot_id '{observed_uuid}' from era {old_era}"),
                    });
                } else {
                    eras.insert(vm_state.boot_era, observed_uuid.to_string());
                }
            }
        }
    }
}

/// Compares a complete `RawObservation` against the model's predicted `MultipassState`.
pub fn compare_observation(
    state: &MultipassState,
    config: &ModelConfig,
    raw: &RawObservation,
    boot_checker: &mut BootIdentityChecker,
) -> Vec<Mismatch> {
    let expected = project_observable(state);
    let mut mismatches = Vec::new();

    // 1. `multipass list --format=json` membership, state, and IPv4 liveness
    for (vm_name, exp_vm) in &expected.instances {
        match raw.list_entries.get(vm_name) {
            None => mismatches.push(Mismatch {
                kind: MismatchKind::MissingInstance,
                subject: format!("list[{vm_name}]"),
                expected: format!("present in state '{}'", exp_vm.lifecycle),
                actual: "absent from `multipass list`".to_string(),
            }),
            Some(list_obs) => {
                if list_obs.state != exp_vm.lifecycle.as_cli_str() {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::LifecycleState,
                        subject: format!("list[{vm_name}].state"),
                        expected: exp_vm.lifecycle.as_cli_str().to_string(),
                        actual: list_obs.state.clone(),
                    });
                }
                let has_ip = !list_obs.ipv4.is_empty();
                if has_ip != exp_vm.expect_ipv4_non_empty {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::Ipv4Liveness,
                        subject: format!("list[{vm_name}].ipv4"),
                        expected: if exp_vm.expect_ipv4_non_empty {
                            "non-empty IPv4 array".to_string()
                        } else {
                            "empty IPv4 array []".to_string()
                        },
                        actual: format!("{:?}", list_obs.ipv4),
                    });
                }
            }
        }
    }

    for observed_name in raw.list_entries.keys() {
        if !expected.instances.contains_key(observed_name) {
            mismatches.push(Mismatch {
                kind: MismatchKind::UnexpectedInstance,
                subject: format!("list[{observed_name}]"),
                expected: "absent".to_string(),
                actual: format!("present ({:?})", raw.list_entries[observed_name]),
            });
        }
    }

    // 2. Deleted instances verified absent via `multipass info <deleted_vm>`
    for deleted_vm in &expected.deleted_vms {
        if raw.deleted_info_missing.get(deleted_vm) != Some(&true) {
            mismatches.push(Mismatch {
                kind: MismatchKind::DeletedInstanceStillPresent,
                subject: format!("info[{deleted_vm}]"),
                expected: "Rejected(MissingInstance)".to_string(),
                actual: format!(
                    "deleted_info_missing={:?}",
                    raw.deleted_info_missing.get(deleted_vm)
                ),
            });
        }
    }

    // 3. `multipass info --format=json <present_vms...>`
    for (vm_name, exp_vm) in &expected.instances {
        match raw.info_entries.get(vm_name) {
            None => mismatches.push(Mismatch {
                kind: MismatchKind::MissingInstance,
                subject: format!("info[{vm_name}]"),
                expected: "present in `multipass info`".to_string(),
                actual: "absent".to_string(),
            }),
            Some(info_obs) => {
                if info_obs.state != exp_vm.lifecycle.as_cli_str() {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::LifecycleState,
                        subject: format!("info[{vm_name}].state"),
                        expected: exp_vm.lifecycle.as_cli_str().to_string(),
                        actual: info_obs.state.clone(),
                    });
                }
                if config.supports_snapshots
                    && info_obs.snapshot_count != Some(exp_vm.snapshot_count)
                {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::SnapshotCount,
                        subject: format!("info[{vm_name}].snapshot_count"),
                        expected: exp_vm.snapshot_count.to_string(),
                        actual: format!("{:?}", info_obs.snapshot_count),
                    });
                }
                if info_obs.cpu_count != exp_vm.expected_info_cpu_count {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::InfoRuntimeField,
                        subject: format!("info[{vm_name}].cpu_count"),
                        expected: format!("{:?}", exp_vm.expected_info_cpu_count),
                        actual: format!("{:?}", info_obs.cpu_count),
                    });
                }
                let info_has_ip = !info_obs.ipv4.is_empty();
                if info_has_ip != exp_vm.expect_ipv4_non_empty {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::Ipv4Liveness,
                        subject: format!("info[{vm_name}].ipv4"),
                        expected: if exp_vm.expect_ipv4_non_empty {
                            "non-empty IPv4 array".to_string()
                        } else {
                            "empty IPv4 array []".to_string()
                        },
                        actual: format!("{:?}", info_obs.ipv4),
                    });
                }
                let mem_populated = info_obs.memory_total_bytes.is_some_and(|b| b > 0);
                if mem_populated != exp_vm.expect_info_memory_populated {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::InfoRuntimeField,
                        subject: format!("info[{vm_name}].memory.total"),
                        expected: if exp_vm.expect_info_memory_populated {
                            "> 0 bytes".to_string()
                        } else {
                            "omitted (not running)".to_string()
                        },
                        actual: format!("{:?}", info_obs.memory_total_bytes),
                    });
                }
            }
        }
    }

    // 4. Formatted hardware resource settings (`multipass get local.<vm>.{cpus,memory,disk}`)
    for (vm_name, exp_vm) in &expected.instances {
        match raw.resource_settings.get(vm_name) {
            None => mismatches.push(Mismatch {
                kind: MismatchKind::FormattedResource,
                subject: format!("local.{vm_name}.*"),
                expected: format!(
                    "cpus={}, memory={}, disk={}",
                    exp_vm.formatted_cpus, exp_vm.formatted_memory, exp_vm.formatted_disk
                ),
                actual: "<missing settings>".to_string(),
            }),
            Some(res) => {
                if res.cpus != exp_vm.formatted_cpus {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::FormattedResource,
                        subject: format!("local.{vm_name}.cpus"),
                        expected: exp_vm.formatted_cpus.clone(),
                        actual: res.cpus.clone(),
                    });
                }
                if res.memory != exp_vm.formatted_memory {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::FormattedResource,
                        subject: format!("local.{vm_name}.memory (formatted)"),
                        expected: exp_vm.formatted_memory.clone(),
                        actual: res.memory.clone(),
                    });
                }
                if res.disk != exp_vm.formatted_disk {
                    mismatches.push(Mismatch {
                        kind: MismatchKind::FormattedResource,
                        subject: format!("local.{vm_name}.disk (formatted)"),
                        expected: exp_vm.formatted_disk.clone(),
                        actual: res.disk.clone(),
                    });
                }
            }
        }
    }

    // 5. Snapshot trees (`multipass snapshots` & `multipass info --snapshots`)
    if config.supports_snapshots {
        compare_snapshots(&expected, raw, &mut mismatches);
    }

    // 6. Guest kernel `boot_id` equivalence across `boot_era`s
    boot_checker.verify_and_record(state, &raw.raw_boot_ids, &mut mismatches);

    mismatches
}

fn compare_snapshots(
    expected: &ExpectedObservable,
    raw: &RawObservation,
    mismatches: &mut Vec<Mismatch>,
) {
    let expected_vms_with_snaps: BTreeSet<String> = expected
        .instances
        .iter()
        .filter(|(_, vm)| !vm.snapshots.is_empty())
        .map(|(name, _)| name.clone())
        .collect();

    let short_vms: BTreeSet<String> = raw.snapshots_short.keys().cloned().collect();
    if short_vms != expected_vms_with_snaps {
        mismatches.push(Mismatch {
            kind: MismatchKind::SnapshotSet,
            subject: "snapshots.info.keys()".to_string(),
            expected: format!("{expected_vms_with_snaps:?}"),
            actual: format!("{short_vms:?}"),
        });
    }

    let detailed_vms: BTreeSet<String> = raw.snapshots_detailed.keys().cloned().collect();
    if detailed_vms != expected_vms_with_snaps {
        mismatches.push(Mismatch {
            kind: MismatchKind::SnapshotSet,
            subject: "info_snapshots.info.keys()".to_string(),
            expected: format!("{expected_vms_with_snaps:?}"),
            actual: format!("{detailed_vms:?}"),
        });
    }

    for vm_name in &expected_vms_with_snaps {
        let exp_snaps = &expected.instances[vm_name].snapshots;
        let exp_keys: BTreeSet<String> = exp_snaps.keys().cloned().collect();

        if let Some(short_map) = raw.snapshots_short.get(vm_name) {
            let actual_keys: BTreeSet<String> = short_map.keys().cloned().collect();
            if actual_keys != exp_keys {
                mismatches.push(Mismatch {
                    kind: MismatchKind::SnapshotSet,
                    subject: format!("snapshots[{vm_name}].keys()"),
                    expected: format!("{exp_keys:?}"),
                    actual: format!("{actual_keys:?}"),
                });
            }
            for (snap_name, exp_snap) in exp_snaps {
                if let Some((parent, comment)) = short_map.get(snap_name) {
                    if parent != &exp_snap.parent {
                        mismatches.push(Mismatch {
                            kind: MismatchKind::SnapshotMetadata,
                            subject: format!("snapshots[{vm_name}.{snap_name}].parent"),
                            expected: format!("{:?}", exp_snap.parent),
                            actual: format!("{parent:?}"),
                        });
                    }
                    if comment != &exp_snap.comment {
                        mismatches.push(Mismatch {
                            kind: MismatchKind::SnapshotMetadata,
                            subject: format!("snapshots[{vm_name}.{snap_name}].comment"),
                            expected: format!("{:?}", exp_snap.comment),
                            actual: format!("{comment:?}"),
                        });
                    }
                }
            }
        }

        if let Some(det_map) = raw.snapshots_detailed.get(vm_name) {
            let actual_keys: BTreeSet<String> = det_map.keys().cloned().collect();
            if actual_keys != exp_keys {
                mismatches.push(Mismatch {
                    kind: MismatchKind::SnapshotSet,
                    subject: format!("info_snapshots[{vm_name}].keys()"),
                    expected: format!("{exp_keys:?}"),
                    actual: format!("{actual_keys:?}"),
                });
            }
            for (snap_name, exp_snap) in exp_snaps {
                if let Some(det) = det_map.get(snap_name) {
                    if det.parent != exp_snap.parent {
                        mismatches.push(Mismatch {
                            kind: MismatchKind::SnapshotMetadata,
                            subject: format!("info_snapshots[{vm_name}.{snap_name}].parent"),
                            expected: format!("{:?}", exp_snap.parent),
                            actual: format!("{:?}", det.parent),
                        });
                    }
                    if det.comment != exp_snap.comment {
                        mismatches.push(Mismatch {
                            kind: MismatchKind::SnapshotMetadata,
                            subject: format!("info_snapshots[{vm_name}.{snap_name}].comment"),
                            expected: format!("{:?}", exp_snap.comment),
                            actual: format!("{:?}", det.comment),
                        });
                    }
                    if det.children != exp_snap.children {
                        mismatches.push(Mismatch {
                            kind: MismatchKind::SnapshotChildrenTree,
                            subject: format!("info_snapshots[{vm_name}.{snap_name}].children"),
                            expected: format!("{:?}", exp_snap.children),
                            actual: format!("{:?}", det.children),
                        });
                    }
                    if det.cpu_count != exp_snap.formatted_cpus {
                        mismatches.push(Mismatch {
                            kind: MismatchKind::SnapshotResourceSpec,
                            subject: format!("info_snapshots[{vm_name}.{snap_name}].cpu_count"),
                            expected: exp_snap.formatted_cpus.clone(),
                            actual: det.cpu_count.clone(),
                        });
                    }
                    if det.memory_size != exp_snap.formatted_memory {
                        mismatches.push(Mismatch {
                            kind: MismatchKind::SnapshotResourceSpec,
                            subject: format!("info_snapshots[{vm_name}.{snap_name}].memory_size"),
                            expected: exp_snap.formatted_memory.clone(),
                            actual: det.memory_size.clone(),
                        });
                    }
                    if det.disk_space != exp_snap.formatted_disk {
                        mismatches.push(Mismatch {
                            kind: MismatchKind::SnapshotResourceSpec,
                            subject: format!("info_snapshots[{vm_name}.{snap_name}].disk_space"),
                            expected: exp_snap.formatted_disk.clone(),
                            actual: det.disk_space.clone(),
                        });
                    }
                }
            }
        }
    }
}
