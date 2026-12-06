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

use crate::model::{
    ActionSchema, ActionTargetRef, CommandFamily, ExpectedOutcome, LifecycleState, ModelConfig,
    MultipassAction, MultipassState, RejectionKind, ScenarioClass, SnapshotState, TargetSelector,
    VmState, instantiate_probe, predict,
};
use crate::trace::TraceArtifact;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BatchShape {
    SingleTarget,
    HomogeneousPair(LifecycleState),
    MixedPair(LifecycleState, LifecycleState),
    MixedExistingAndMissing,
    AllEmpty,
    AllNonEmpty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SnapshotPosition {
    IsolatedRoot,
    RootWithChildren,
    InternalWithChildren,
    NonRootLeaf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BootTransitionKind {
    InitialLaunchBoot,
    ColdStartRotation,
    SuspendResumePreservation,
    IdempotentRunningStart,
    RestartRunningRotation,
    RestartStoppedColdBoot,
    RestartSuspendedRotation,
    SnapshotRestartRotation,
    FailedDuplicateSnapshotRestartRotation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CoverageAtom {
    /// Command/outcome check emitted for targeted VMs (or `None` for Launch / empty `--all` / missing VMs).
    LifecycleEdge {
        from: Option<LifecycleState>,
        family: CommandFamily,
        outcome: ExpectedOutcome,
    },
    /// Target shape for selector commands (`Start`, `Stop`, `Suspend`, `Restart`, `DeleteInstances`).
    Batch(BatchShape),
    /// Modeled state-effect atom: emitted ONLY when `action` is `DeleteSnapshot { vm, snapshot, .. }`,
    /// `snapshot` existed in `pre_state.vms[vm]`, and `post_state.vms[vm]` still exists without `snapshot`.
    SnapshotDelete {
        position: SnapshotPosition,
        was_head: bool,
    },
    /// Modeled state-effect atom: emitted ONLY when `action` is `Restore { vm, snapshot, .. }`
    /// with `ExpectedOutcome::Success` and `post_state.vms[vm].head_snapshot == Some(snapshot)`.
    SnapshotRestore {
        position: SnapshotPosition,
        rewound_head: bool,
        was_dirty_before_restore: bool,
    },
    /// Modeled state-effect atom: emitted ONLY when `action` is `Snapshot { vm, .. }` with
    /// `ExpectedOutcome::Success` and its parent snapshot already had at least one child in `pre_state`.
    SnapshotBranchCreated,
    /// Modeled state-effect atom: emitted ONLY when `action` is `DeleteInstances { .. }` for VMs
    /// present in `pre_state.vms` and absent in `post_state.vms`.
    InstanceDelete { had_snapshots: bool },
    /// Modeled state-effect atom: emitted ONLY when `action` is `Clone { .. }` with
    /// `ExpectedOutcome::Success`.
    CloneCreated {
        auto_named: bool,
        source_had_snapshots: bool,
    },
    /// Modeled state-effect atom: emitted ONLY for targeted VMs that end in `Running` in `post_state`
    /// and exhibit the corresponding `boot_era` relation.
    BootTransition(BootTransitionKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoverageScope {
    PlannedPredictions,
    ExecutedCampaign,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtomCount {
    pub atom: CoverageAtom,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassCount {
    pub class: ScenarioClass,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyCount {
    pub family: CommandFamily,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageReport {
    pub scope: CoverageScope,
    pub steps_planned: usize,
    pub steps_attempted: usize,
    pub commands_with_receipt: usize,
    pub steps_verified: usize,
    /// Populated on `PlannedPredictions`: predicted atoms across planned actions.
    pub planned_atoms: Vec<AtomCount>,
    /// Populated on `ExecutedCampaign`: strictly transitions where `step.passed == true`.
    pub verified_atoms: Vec<AtomCount>,
    /// Populated on `ExecutedCampaign`: predicted check atoms of steps that received a receipt
    /// (`step.receipt.is_some()`) yet failed observation or model verification (`!step.passed`).
    /// Empty for `Spawn` / `StepMutation` failures (`step.receipt.is_none()`).
    pub unverified_target_atoms: Vec<AtomCount>,
    pub by_class: Vec<ClassCount>,
    pub by_family: Vec<FamilyCount>,
}

/// Pure, in-memory tracker used during walk generation for novelty scoring and `PlannedPredictions` reports.
#[derive(Debug, Clone, Default)]
pub struct PlannedCoverageTracker {
    steps_planned: usize,
    atom_counts: BTreeMap<CoverageAtom, u64>,
    class_counts: BTreeMap<ScenarioClass, u64>,
    family_counts: BTreeMap<CommandFamily, u64>,
}

impl PlannedCoverageTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn atom_count(&self, atom: &CoverageAtom) -> u64 {
        self.atom_counts.get(atom).copied().unwrap_or(0)
    }

    pub fn unique_atom_count(&self) -> usize {
        self.atom_counts.len()
    }

    pub fn record_planned_step(
        &mut self,
        class: ScenarioClass,
        pre_state: &MultipassState,
        action: &MultipassAction,
        outcome: ExpectedOutcome,
        post_state: &MultipassState,
    ) {
        self.steps_planned += 1;
        *self.class_counts.entry(class).or_insert(0) += 1;
        *self.family_counts.entry(action.family()).or_insert(0) += 1;

        for atom in transition_atoms(pre_state, action, outcome, post_state) {
            *self.atom_counts.entry(atom).or_insert(0) += 1;
        }
    }

    pub fn to_report(&self) -> CoverageReport {
        CoverageReport {
            scope: CoverageScope::PlannedPredictions,
            steps_planned: self.steps_planned,
            steps_attempted: 0,
            commands_with_receipt: 0,
            steps_verified: 0,
            planned_atoms: map_to_atom_counts(&self.atom_counts),
            verified_atoms: Vec::new(),
            unverified_target_atoms: Vec::new(),
            by_class: map_to_class_counts(&self.class_counts),
            by_family: map_to_family_counts(&self.family_counts),
        }
    }
}

/// Executed-campaign tracker separating attempted commands, receipts, verified transitions,
/// and unverified target checks.
#[derive(Debug, Clone, Default)]
pub struct ExecutedCampaignTracker {
    steps_planned: usize,
    steps_attempted: usize,
    commands_with_receipt: usize,
    steps_verified: usize,
    verified_atoms: BTreeMap<CoverageAtom, u64>,
    unverified_target_atoms: BTreeMap<CoverageAtom, u64>,
    verified_by_class: BTreeMap<ScenarioClass, u64>,
    verified_by_family: BTreeMap<CommandFamily, u64>,
}

impl ExecutedCampaignTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records an executed `TraceArtifact` using strict `receipt` and `step.passed` gating.
    pub fn record_executed_trace(&mut self, trace: &TraceArtifact) {
        self.steps_planned += trace.actions.len();

        let mut pre_state = MultipassState::new();
        for step in &trace.steps {
            self.steps_attempted += 1;

            if step.receipt.is_none() {
                break;
            }

            self.commands_with_receipt += 1;
            let atoms = transition_atoms(
                &pre_state,
                &step.action,
                step.expected_outcome,
                &step.expected_state,
            );

            if step.passed {
                self.steps_verified += 1;
                let class = infer_action_scenario_class(
                    &pre_state,
                    &step.action,
                    step.expected_outcome,
                    &step.expected_state,
                );
                *self.verified_by_class.entry(class).or_insert(0) += 1;
                *self
                    .verified_by_family
                    .entry(step.action.family())
                    .or_insert(0) += 1;
                for atom in atoms {
                    *self.verified_atoms.entry(atom).or_insert(0) += 1;
                }
                pre_state = step.expected_state.clone();
            } else {
                for atom in atoms {
                    *self.unverified_target_atoms.entry(atom).or_insert(0) += 1;
                }
                break;
            }
        }
    }

    pub fn to_report(&self) -> CoverageReport {
        CoverageReport {
            scope: CoverageScope::ExecutedCampaign,
            steps_planned: self.steps_planned,
            steps_attempted: self.steps_attempted,
            commands_with_receipt: self.commands_with_receipt,
            steps_verified: self.steps_verified,
            planned_atoms: Vec::new(),
            verified_atoms: map_to_atom_counts(&self.verified_atoms),
            unverified_target_atoms: map_to_atom_counts(&self.unverified_target_atoms),
            by_class: map_to_class_counts(&self.verified_by_class),
            by_family: map_to_family_counts(&self.verified_by_family),
        }
    }
}

/// Computes the exact `CoverageAtom` set for a concrete `(pre_state, action, outcome, post_state)`
/// transition. Uses exhaustive matches on `MultipassAction` (no `_ =>` wildcards) so adding a new
/// command produces an immediate compile-time prompt to specify its coverage atoms.
pub fn transition_atoms(
    pre_state: &MultipassState,
    action: &MultipassAction,
    outcome: ExpectedOutcome,
    post_state: &MultipassState,
) -> BTreeSet<CoverageAtom> {
    let mut atoms = BTreeSet::new();
    let family = action.family();

    // 1. Command & target-shape atoms (`LifecycleEdge` and `Batch`)
    match action.target_ref() {
        ActionTargetRef::SingleVm(vm) => {
            atoms.insert(CoverageAtom::LifecycleEdge {
                from: pre_state.vms.get(vm).map(|v| v.lifecycle),
                family,
                outcome,
            });
        }
        ActionTargetRef::Selector(targets) => {
            record_selector_atoms(pre_state, targets, family, outcome, &mut atoms);
        }
    }

    // 2. Action- + Effect-gated structural transitions (exhaustive over all `MultipassAction`s)
    match action {
        MultipassAction::DeleteSnapshot { vm, snapshot, .. } => {
            if let Some(pre_vm) = pre_state.vms.get(vm)
                && let Some(pre_snap) = pre_vm.snapshots.get(snapshot)
                && post_state
                    .vms
                    .get(vm)
                    .is_some_and(|post_vm| !post_vm.snapshots.contains_key(snapshot))
            {
                let position = classify_snapshot_position(pre_vm, pre_snap);
                let was_head = pre_vm.head_snapshot.as_deref() == Some(snapshot.as_str());
                atoms.insert(CoverageAtom::SnapshotDelete { position, was_head });
            }
        }
        MultipassAction::DeleteInstances { targets, .. } => {
            let candidate_names = match targets {
                TargetSelector::All => pre_state.existing_vm_names(),
                TargetSelector::Names(names) => names.clone(),
            };
            for vm_name in candidate_names {
                if let Some(pre_vm) = pre_state.vms.get(&vm_name)
                    && !post_state.vms.contains_key(&vm_name)
                {
                    atoms.insert(CoverageAtom::InstanceDelete {
                        had_snapshots: !pre_vm.snapshots.is_empty(),
                    });
                }
            }
        }
        MultipassAction::Restore { vm, snapshot, .. } => {
            if outcome == ExpectedOutcome::Success
                && let Some(pre_vm) = pre_state.vms.get(vm)
                && let Some(pre_snap) = pre_vm.snapshots.get(snapshot)
                && post_state
                    .vms
                    .get(vm)
                    .is_some_and(|post_vm| post_vm.head_snapshot.as_deref() == Some(snapshot))
            {
                let position = classify_snapshot_position(pre_vm, pre_snap);
                let rewound_head = pre_vm.head_snapshot.as_deref() != Some(snapshot.as_str());
                atoms.insert(CoverageAtom::SnapshotRestore {
                    position,
                    rewound_head,
                    was_dirty_before_restore: pre_vm.dirty_since_snapshot,
                });
            }
        }
        MultipassAction::Snapshot { vm, .. } => {
            if outcome == ExpectedOutcome::Success
                && let Some(pre_vm) = pre_state.vms.get(vm)
                && let Some(post_vm) = post_state.vms.get(vm)
                && post_vm.snapshots.len() > pre_vm.snapshots.len()
                && let Some(ref parent_name) = pre_vm.head_snapshot
                && !pre_vm.children_of(parent_name).is_empty()
            {
                atoms.insert(CoverageAtom::SnapshotBranchCreated);
            }
        }
        MultipassAction::Clone { source, name } => {
            if outcome == ExpectedOutcome::Success
                && let Some(pre_src) = pre_state.vms.get(source)
            {
                atoms.insert(CoverageAtom::CloneCreated {
                    auto_named: name.is_none(),
                    source_had_snapshots: !pre_src.snapshots.is_empty(),
                });
            }
        }
        MultipassAction::Launch { .. }
        | MultipassAction::Start { .. }
        | MultipassAction::Stop { .. }
        | MultipassAction::Suspend { .. }
        | MultipassAction::Restart { .. } => {}
    }

    // 3. Modeled-effect `BootTransition` (exhaustive over `MultipassAction` for targeted Running VMs)
    for (vm_name, post_vm) in &post_state.vms {
        if post_vm.lifecycle != LifecycleState::Running || !action.targets_vm(vm_name.as_str()) {
            continue;
        }

        match pre_state.vms.get(vm_name) {
            None => match action {
                MultipassAction::Launch { .. } if outcome == ExpectedOutcome::Success => {
                    atoms.insert(CoverageAtom::BootTransition(
                        BootTransitionKind::InitialLaunchBoot,
                    ));
                }
                MultipassAction::Launch { .. }
                | MultipassAction::Clone { .. }
                | MultipassAction::Start { .. }
                | MultipassAction::Stop { .. }
                | MultipassAction::Suspend { .. }
                | MultipassAction::Restart { .. }
                | MultipassAction::DeleteInstances { .. }
                | MultipassAction::DeleteSnapshot { .. }
                | MultipassAction::Snapshot { .. }
                | MultipassAction::Restore { .. } => {}
            },
            Some(pre_vm) => {
                if post_vm.boot_era > pre_vm.boot_era {
                    match action {
                        MultipassAction::Start { .. } => {
                            atoms.insert(CoverageAtom::BootTransition(
                                BootTransitionKind::ColdStartRotation,
                            ));
                        }
                        MultipassAction::Restart { .. } => {
                            let kind = match pre_vm.lifecycle {
                                LifecycleState::Running => {
                                    BootTransitionKind::RestartRunningRotation
                                }
                                LifecycleState::Stopped => {
                                    BootTransitionKind::RestartStoppedColdBoot
                                }
                                LifecycleState::Suspended => {
                                    BootTransitionKind::RestartSuspendedRotation
                                }
                            };
                            atoms.insert(CoverageAtom::BootTransition(kind));
                        }
                        MultipassAction::Snapshot { .. } => match outcome {
                            ExpectedOutcome::Success => {
                                atoms.insert(CoverageAtom::BootTransition(
                                    BootTransitionKind::SnapshotRestartRotation,
                                ));
                            }
                            ExpectedOutcome::Rejected(RejectionKind::SnapshotNameTaken) => {
                                atoms.insert(CoverageAtom::BootTransition(
                                    BootTransitionKind::FailedDuplicateSnapshotRestartRotation,
                                ));
                            }
                            ExpectedOutcome::Rejected(_) => {}
                        },
                        MultipassAction::Launch { .. }
                        | MultipassAction::Clone { .. }
                        | MultipassAction::Stop { .. }
                        | MultipassAction::Suspend { .. }
                        | MultipassAction::DeleteInstances { .. }
                        | MultipassAction::DeleteSnapshot { .. }
                        | MultipassAction::Restore { .. } => {}
                    }
                } else if post_vm.boot_era == pre_vm.boot_era && outcome == ExpectedOutcome::Success
                {
                    match action {
                        MultipassAction::Start { .. } => match pre_vm.lifecycle {
                            LifecycleState::Suspended => {
                                atoms.insert(CoverageAtom::BootTransition(
                                    BootTransitionKind::SuspendResumePreservation,
                                ));
                            }
                            LifecycleState::Running => {
                                atoms.insert(CoverageAtom::BootTransition(
                                    BootTransitionKind::IdempotentRunningStart,
                                ));
                            }
                            LifecycleState::Stopped => {}
                        },
                        MultipassAction::Launch { .. }
                        | MultipassAction::Clone { .. }
                        | MultipassAction::Stop { .. }
                        | MultipassAction::Suspend { .. }
                        | MultipassAction::Restart { .. }
                        | MultipassAction::DeleteInstances { .. }
                        | MultipassAction::DeleteSnapshot { .. }
                        | MultipassAction::Snapshot { .. }
                        | MultipassAction::Restore { .. } => {}
                    }
                }
            }
        }
    }

    atoms
}

/// Pure, RNG-free extraction of the `CoverageAtom`s that instantiating `schema` at `pre_state`
/// will exercise. Guaranteed equal to `transition_atoms` on any `instantiate` output.
pub fn schema_atoms(
    schema: &ActionSchema,
    pre_state: &MultipassState,
    config: &ModelConfig,
) -> BTreeSet<CoverageAtom> {
    let rep_action = instantiate_probe(schema, pre_state, config);
    let pred = predict(pre_state, &rep_action);
    transition_atoms(pre_state, &rep_action, pred.outcome, &pred.next_state)
}

/// Preserved backward-compatible wrapper forwarding to `crate::model::instantiate_probe`.
pub fn representative_action_for_schema(
    schema: &ActionSchema,
    pre_state: &MultipassState,
    config: &ModelConfig,
) -> MultipassAction {
    instantiate_probe(schema, pre_state, config)
}

fn record_selector_atoms(
    pre_state: &MultipassState,
    targets: &TargetSelector,
    family: CommandFamily,
    outcome: ExpectedOutcome,
    atoms: &mut BTreeSet<CoverageAtom>,
) {
    match targets {
        TargetSelector::All => {
            if pre_state.vms.is_empty() {
                atoms.insert(CoverageAtom::Batch(BatchShape::AllEmpty));
                atoms.insert(CoverageAtom::LifecycleEdge {
                    from: None,
                    family,
                    outcome,
                });
            } else {
                atoms.insert(CoverageAtom::Batch(BatchShape::AllNonEmpty));
                for vm in pre_state.vms.values() {
                    atoms.insert(CoverageAtom::LifecycleEdge {
                        from: Some(vm.lifecycle),
                        family,
                        outcome,
                    });
                }
            }
        }
        TargetSelector::Names(names) => {
            for name in names {
                atoms.insert(CoverageAtom::LifecycleEdge {
                    from: pre_state.vms.get(name).map(|v| v.lifecycle),
                    family,
                    outcome,
                });
            }
            if names.len() == 1 {
                atoms.insert(CoverageAtom::Batch(BatchShape::SingleTarget));
            } else if names.len() >= 2 {
                let present_states: Vec<LifecycleState> = names
                    .iter()
                    .filter_map(|n| pre_state.vms.get(n).map(|v| v.lifecycle))
                    .collect();
                if present_states.len() == names.len() {
                    let min_st = *present_states.iter().min().expect("non-empty");
                    let max_st = *present_states.iter().max().expect("non-empty");
                    if min_st == max_st {
                        atoms.insert(CoverageAtom::Batch(BatchShape::HomogeneousPair(min_st)));
                    } else {
                        atoms.insert(CoverageAtom::Batch(BatchShape::MixedPair(min_st, max_st)));
                    }
                } else if !present_states.is_empty() {
                    atoms.insert(CoverageAtom::Batch(BatchShape::MixedExistingAndMissing));
                }
            }
        }
    }
}

fn classify_snapshot_position(pre_vm: &VmState, pre_snap: &SnapshotState) -> SnapshotPosition {
    let has_parent = pre_snap.parent.is_some();
    let has_children = !pre_vm.children_of(&pre_snap.name).is_empty();
    match (has_parent, has_children) {
        (false, false) => SnapshotPosition::IsolatedRoot,
        (false, true) => SnapshotPosition::RootWithChildren,
        (true, true) => SnapshotPosition::InternalWithChildren,
        (true, false) => SnapshotPosition::NonRootLeaf,
    }
}

fn infer_action_scenario_class(
    pre_state: &MultipassState,
    _action: &MultipassAction,
    outcome: ExpectedOutcome,
    post_state: &MultipassState,
) -> ScenarioClass {
    match outcome {
        ExpectedOutcome::Rejected(_) => ScenarioClass::Negative,
        ExpectedOutcome::Success => {
            if pre_state == post_state {
                ScenarioClass::Idempotent
            } else {
                ScenarioClass::Valid
            }
        }
    }
}

fn map_to_atom_counts(map: &BTreeMap<CoverageAtom, u64>) -> Vec<AtomCount> {
    map.iter()
        .map(|(&atom, &count)| AtomCount { atom, count })
        .collect()
}

fn map_to_class_counts(map: &BTreeMap<ScenarioClass, u64>) -> Vec<ClassCount> {
    map.iter()
        .map(|(&class, &count)| ClassCount { class, count })
        .collect()
}

fn map_to_family_counts(map: &BTreeMap<CommandFamily, u64>) -> Vec<FamilyCount> {
    map.iter()
        .map(|(&family, &count)| FamilyCount { family, count })
        .collect()
}
