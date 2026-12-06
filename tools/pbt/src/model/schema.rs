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

pub use crate::model::action::{
    ActionTargetRef, CommandFamily, MultipassAction, ScenarioClass, TargetSelector,
};
pub use crate::model::legality::{action_schemas, check_action_legality};
pub use crate::model::names::{
    NameAllocator, fresh_probe_snapshot_name, fresh_probe_vm_name, is_auto_snapshot_name,
};

use crate::model::names::random_alnum;
use crate::model::state::{ModelConfig, MultipassState, ResourceSpec};
use rand::{Rng, RngExt};
use serde::{Deserialize, Serialize};

/// Target-cardinality bucket used by the 4-level hierarchical sampler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TargetBucket {
    NoneOrSingle,
    Pair,
    All,
    MissingOrMixed,
}

/// Symbolic target specification inside a pure `ActionSchema`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TargetSchema {
    Existing(Vec<String>),
    All,
    FreshMissing,
    Deleted(String),
    MixedExistingAndFreshMissing(String),
}

impl TargetSchema {
    pub fn bucket(&self) -> TargetBucket {
        match self {
            Self::Existing(names) if names.len() >= 2 => TargetBucket::Pair,
            Self::Existing(_) => TargetBucket::NoneOrSingle,
            Self::All => TargetBucket::All,
            Self::FreshMissing | Self::Deleted(_) | Self::MixedExistingAndFreshMissing(_) => {
                TargetBucket::MissingOrMixed
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SingleVmTargetSchema {
    Existing(String),
    FreshMissing,
    Deleted(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SnapshotTargetSchema {
    Existing(String),
    FreshMissing,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SnapshotNamingSchema {
    Auto,
    FreshCustom,
    Duplicate(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CloneNamingSchema {
    Auto,
    FreshCustom,
    Duplicate(String),
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum InvalidResourceKind {
    ZeroCpus,
    BelowMinMemory,
    BelowMinDisk,
}

/// Pure, RNG-free description of an available action family and its parameter constraints.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ActionSchema {
    LaunchValid,
    LaunchDuplicateName {
        existing_vm: String,
    },
    LaunchInvalidResources {
        kind: InvalidResourceKind,
    },
    Clone {
        class: ScenarioClass,
        source: SingleVmTargetSchema,
        naming: CloneNamingSchema,
    },
    Start {
        class: ScenarioClass,
        targets: TargetSchema,
    },
    Stop {
        class: ScenarioClass,
        targets: TargetSchema,
        force: bool,
    },
    Suspend {
        class: ScenarioClass,
        targets: TargetSchema,
    },
    Restart {
        class: ScenarioClass,
        targets: TargetSchema,
        running_only: bool,
    },
    DeleteInstances {
        class: ScenarioClass,
        targets: TargetSchema,
        force: bool,
    },
    DeleteSnapshot {
        class: ScenarioClass,
        vm: SingleVmTargetSchema,
        snapshot: SnapshotTargetSchema,
        force: bool,
    },
    Snapshot {
        class: ScenarioClass,
        vm: SingleVmTargetSchema,
        naming: SnapshotNamingSchema,
        with_comment: bool,
        restart: bool,
    },
    Restore {
        class: ScenarioClass,
        vm: SingleVmTargetSchema,
        snapshot: SnapshotTargetSchema,
        destructive: bool,
    },
}

impl ActionSchema {
    pub fn family(&self) -> CommandFamily {
        match self {
            Self::LaunchValid
            | Self::LaunchDuplicateName { .. }
            | Self::LaunchInvalidResources { .. } => CommandFamily::Launch,
            Self::Clone { .. } => CommandFamily::Clone,
            Self::Start { .. } => CommandFamily::Start,
            Self::Stop { .. } => CommandFamily::Stop,
            Self::Suspend { .. } => CommandFamily::Suspend,
            Self::Restart { .. } => CommandFamily::Restart,
            Self::DeleteInstances { .. } => CommandFamily::DeleteInstance,
            Self::DeleteSnapshot { .. } => CommandFamily::DeleteSnapshot,
            Self::Snapshot { .. } => CommandFamily::Snapshot,
            Self::Restore { .. } => CommandFamily::Restore,
        }
    }

    pub fn scenario_class(&self) -> ScenarioClass {
        match self {
            Self::LaunchValid => ScenarioClass::Valid,
            Self::LaunchDuplicateName { .. } | Self::LaunchInvalidResources { .. } => {
                ScenarioClass::Negative
            }
            Self::Clone { class, .. }
            | Self::Start { class, .. }
            | Self::Stop { class, .. }
            | Self::Suspend { class, .. }
            | Self::Restart { class, .. }
            | Self::DeleteInstances { class, .. }
            | Self::DeleteSnapshot { class, .. }
            | Self::Snapshot { class, .. }
            | Self::Restore { class, .. } => *class,
        }
    }

    pub fn target_bucket(&self) -> TargetBucket {
        match self {
            Self::LaunchValid
            | Self::LaunchDuplicateName { .. }
            | Self::LaunchInvalidResources { .. } => TargetBucket::NoneOrSingle,

            Self::Start { targets, .. }
            | Self::Stop { targets, .. }
            | Self::Suspend { targets, .. }
            | Self::Restart { targets, .. }
            | Self::DeleteInstances { targets, .. } => targets.bucket(),

            Self::DeleteSnapshot { vm, snapshot, .. } | Self::Restore { vm, snapshot, .. } => {
                match (vm, snapshot) {
                    (SingleVmTargetSchema::Existing(_), SnapshotTargetSchema::Existing(_)) => {
                        TargetBucket::NoneOrSingle
                    }
                    (SingleVmTargetSchema::Existing(_), SnapshotTargetSchema::FreshMissing)
                    | (SingleVmTargetSchema::FreshMissing, _)
                    | (SingleVmTargetSchema::Deleted(_), _) => TargetBucket::MissingOrMixed,
                }
            }

            Self::Snapshot { vm, .. } | Self::Clone { source: vm, .. } => match vm {
                SingleVmTargetSchema::Existing(_) => TargetBucket::NoneOrSingle,
                SingleVmTargetSchema::FreshMissing | SingleVmTargetSchema::Deleted(_) => {
                    TargetBucket::MissingOrMixed
                }
            },
        }
    }
}

/// Strategy source for turning a symbolic `ActionSchema` into a concrete `MultipassAction`,
/// shared by randomized walk sampling (`RngInstantiationSource`) and RNG-free coverage scoring
/// (`ProbeInstantiationSource`).
pub trait InstantiationSource {
    fn fresh_vm_name(&mut self, state: &MultipassState, avoid: Option<&str>) -> String;
    fn fresh_snapshot_name(&mut self, state: &MultipassState) -> String;
    fn valid_spec(&mut self, config: &ModelConfig) -> ResourceSpec;
    fn snapshot_comment(&mut self) -> String;
}

pub struct RngInstantiationSource<'a, R: Rng + ?Sized> {
    pub rng: &'a mut R,
    pub alloc: &'a mut NameAllocator,
}

impl<R: Rng + ?Sized> InstantiationSource for RngInstantiationSource<'_, R> {
    fn fresh_vm_name(&mut self, state: &MultipassState, avoid: Option<&str>) -> String {
        loop {
            let candidate = self.alloc.next_vm_name(state, self.rng);
            if avoid != Some(candidate.as_str()) {
                return candidate;
            }
        }
    }

    fn fresh_snapshot_name(&mut self, _state: &MultipassState) -> String {
        self.alloc.next_snapshot_name(self.rng)
    }

    fn valid_spec(&mut self, config: &ModelConfig) -> ResourceSpec {
        let cpus = self.rng.random_range(config.min_cpus..=config.max_cpus);
        let (mem_first, mem_count) = config.memory_grid();
        let mem_idx = self.rng.random_range(0..mem_count);
        let memory_mib = mem_first + mem_idx * config.resource_step_mib;

        let (disk_first, disk_count) = config.disk_grid();
        let disk_idx = self.rng.random_range(0..disk_count);
        let disk_mib = disk_first + disk_idx * config.resource_step_mib;

        ResourceSpec {
            cpus,
            memory_mib,
            disk_mib,
        }
    }

    fn snapshot_comment(&mut self) -> String {
        format!("note-{}", random_alnum(self.rng, 4))
    }
}

/// Deterministic, RNG-free instantiation source used by `schema_atoms` / `instantiate_probe`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProbeInstantiationSource;

impl InstantiationSource for ProbeInstantiationSource {
    fn fresh_vm_name(&mut self, state: &MultipassState, avoid: Option<&str>) -> String {
        fresh_probe_vm_name(state, avoid)
    }

    fn fresh_snapshot_name(&mut self, state: &MultipassState) -> String {
        fresh_probe_snapshot_name(state)
    }

    fn valid_spec(&mut self, config: &ModelConfig) -> ResourceSpec {
        config.min_valid_spec()
    }

    fn snapshot_comment(&mut self) -> String {
        "note-prob".to_string()
    }
}

/// Single authoritative `ActionSchema -> MultipassAction` constructor.
pub fn instantiate_with<S: InstantiationSource>(
    schema: &ActionSchema,
    state: &MultipassState,
    config: &ModelConfig,
    source: &mut S,
) -> MultipassAction {
    match schema {
        ActionSchema::LaunchValid => MultipassAction::Launch {
            vm: source.fresh_vm_name(state, None),
            spec: source.valid_spec(config),
        },
        ActionSchema::LaunchDuplicateName { existing_vm } => MultipassAction::Launch {
            vm: existing_vm.clone(),
            spec: source.valid_spec(config),
        },
        ActionSchema::LaunchInvalidResources { kind } => {
            let mut spec = config.min_valid_spec();
            match kind {
                InvalidResourceKind::ZeroCpus => spec.cpus = 0,
                InvalidResourceKind::BelowMinMemory => spec.memory_mib = 256,
                InvalidResourceKind::BelowMinDisk => spec.disk_mib = 512,
            }
            MultipassAction::Launch {
                vm: source.fresh_vm_name(state, None),
                spec,
            }
        }
        ActionSchema::Start { targets, .. } => MultipassAction::Start {
            targets: instantiate_targets_with(targets, state, source),
        },
        ActionSchema::Stop { targets, force, .. } => MultipassAction::Stop {
            targets: instantiate_targets_with(targets, state, source),
            force: *force,
        },
        ActionSchema::Suspend { targets, .. } => MultipassAction::Suspend {
            targets: instantiate_targets_with(targets, state, source),
        },
        ActionSchema::Restart {
            targets,
            running_only,
            ..
        } => MultipassAction::Restart {
            targets: instantiate_targets_with(targets, state, source),
            running_only: *running_only,
        },
        ActionSchema::DeleteInstances { targets, force, .. } => MultipassAction::DeleteInstances {
            targets: instantiate_targets_with(targets, state, source),
            force: *force,
        },
        ActionSchema::DeleteSnapshot {
            vm,
            snapshot,
            force,
            ..
        } => MultipassAction::DeleteSnapshot {
            vm: instantiate_single_vm_with(vm, state, source),
            snapshot: instantiate_snapshot_target_with(snapshot, state, source),
            force: *force,
        },
        ActionSchema::Snapshot {
            vm,
            naming,
            with_comment,
            restart,
            ..
        } => {
            let name = match naming {
                SnapshotNamingSchema::Auto => None,
                SnapshotNamingSchema::FreshCustom => Some(source.fresh_snapshot_name(state)),
                SnapshotNamingSchema::Duplicate(dup) => Some(dup.clone()),
            };
            let comment = with_comment.then(|| source.snapshot_comment());
            MultipassAction::Snapshot {
                vm: instantiate_single_vm_with(vm, state, source),
                name,
                comment,
                restart: *restart,
            }
        }
        ActionSchema::Restore {
            vm,
            snapshot,
            destructive,
            ..
        } => MultipassAction::Restore {
            vm: instantiate_single_vm_with(vm, state, source),
            snapshot: instantiate_snapshot_target_with(snapshot, state, source),
            destructive: *destructive,
        },
        ActionSchema::Clone {
            source: vm_source,
            naming,
            ..
        } => {
            let name = match naming {
                CloneNamingSchema::Auto => None,
                CloneNamingSchema::FreshCustom => Some(source.fresh_vm_name(state, None)),
                CloneNamingSchema::Duplicate(dup) => Some(dup.clone()),
                CloneNamingSchema::Invalid => Some("9invalid-clone-".to_string()),
            };
            MultipassAction::Clone {
                source: instantiate_single_vm_with(vm_source, state, source),
                name,
            }
        }
    }
}

/// Samples a concrete `MultipassAction` from a pure `ActionSchema` using `rng` and `alloc`.
pub fn instantiate<R: Rng + ?Sized>(
    schema: &ActionSchema,
    state: &MultipassState,
    config: &ModelConfig,
    rng: &mut R,
    alloc: &mut NameAllocator,
) -> MultipassAction {
    let mut source = RngInstantiationSource { rng, alloc };
    instantiate_with(schema, state, config, &mut source)
}

/// Builds a deterministic, collision-free probe `MultipassAction` for `schema` without RNG.
pub fn instantiate_probe(
    schema: &ActionSchema,
    state: &MultipassState,
    config: &ModelConfig,
) -> MultipassAction {
    let mut source = ProbeInstantiationSource;
    instantiate_with(schema, state, config, &mut source)
}

fn instantiate_targets_with<S: InstantiationSource>(
    target: &TargetSchema,
    state: &MultipassState,
    source: &mut S,
) -> TargetSelector {
    match target {
        TargetSchema::Existing(names) => TargetSelector::Names(names.clone()),
        TargetSchema::All => TargetSelector::All,
        TargetSchema::FreshMissing => {
            TargetSelector::Names(vec![source.fresh_vm_name(state, None)])
        }
        TargetSchema::Deleted(name) => TargetSelector::Names(vec![name.clone()]),
        TargetSchema::MixedExistingAndFreshMissing(existing) => TargetSelector::Names(vec![
            existing.clone(),
            source.fresh_vm_name(state, Some(existing.as_str())),
        ]),
    }
}

fn instantiate_single_vm_with<S: InstantiationSource>(
    vm: &SingleVmTargetSchema,
    state: &MultipassState,
    source: &mut S,
) -> String {
    match vm {
        SingleVmTargetSchema::Existing(name) | SingleVmTargetSchema::Deleted(name) => name.clone(),
        SingleVmTargetSchema::FreshMissing => source.fresh_vm_name(state, None),
    }
}

fn instantiate_snapshot_target_with<S: InstantiationSource>(
    snapshot: &SnapshotTargetSchema,
    state: &MultipassState,
    source: &mut S,
) -> String {
    match snapshot {
        SnapshotTargetSchema::Existing(s) => s.clone(),
        SnapshotTargetSchema::FreshMissing => source.fresh_snapshot_name(state),
    }
}
