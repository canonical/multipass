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

use crate::model::action::{MultipassAction, TargetSelector};
use crate::model::observer::{ExpectedObservable, project_observable};
use crate::model::state::{LifecycleState, MultipassState, SnapshotState, VmState};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;

/// Specific domain rejection categories predicted by the model and matched in CLI stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RejectionKind {
    MissingInstance,
    NameAlreadyExists,
    InvalidLifecycleState,
    ConfirmationUnavailable,
    InvalidResources,
    SnapshotNameTaken,
    MissingSnapshot,
}

impl fmt::Display for RejectionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::MissingInstance => "MissingInstance",
            Self::NameAlreadyExists => "NameAlreadyExists",
            Self::InvalidLifecycleState => "InvalidLifecycleState",
            Self::ConfirmationUnavailable => "ConfirmationUnavailable",
            Self::InvalidResources => "InvalidResources",
            Self::SnapshotNameTaken => "SnapshotNameTaken",
            Self::MissingSnapshot => "MissingSnapshot",
        };
        f.write_str(s)
    }
}

/// Predicted command outcome (orthogonal to state effect, since some rejections mutate state).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ExpectedOutcome {
    Success,
    Rejected(RejectionKind),
}

impl fmt::Display for ExpectedOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Success => f.write_str("Success"),
            Self::Rejected(kind) => write!(f, "Rejected({kind})"),
        }
    }
}

/// Full deterministic transition prediction for `(state, action)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransitionPrediction {
    pub outcome: ExpectedOutcome,
    pub next_state: MultipassState,
    pub expected_observable: ExpectedObservable,
}

/// Pure, deterministic state transition predictor for Multipass commands.
pub fn predict(state: &MultipassState, action: &MultipassAction) -> TransitionPrediction {
    let mut next = state.clone();
    let outcome = apply_in_place(&mut next, action);
    let expected_observable = project_observable(&next);
    TransitionPrediction {
        outcome,
        next_state: next,
        expected_observable,
    }
}

fn apply_in_place(state: &mut MultipassState, action: &MultipassAction) -> ExpectedOutcome {
    match action {
        MultipassAction::Launch { vm, spec } => {
            if !spec.is_multipass_valid() || !is_valid_hostname(vm) {
                return ExpectedOutcome::Rejected(RejectionKind::InvalidResources);
            }
            if state.vms.contains_key(vm) {
                return ExpectedOutcome::Rejected(RejectionKind::NameAlreadyExists);
            }
            state.deleted_vms.remove(vm);
            state
                .vms
                .insert(vm.clone(), VmState::new_launched(spec.clone()));
            ExpectedOutcome::Success
        }
        MultipassAction::Clone { source, name } => {
            let Some(src_vm) = state.vms.get(source) else {
                return ExpectedOutcome::Rejected(RejectionKind::MissingInstance);
            };
            if src_vm.lifecycle != LifecycleState::Stopped {
                return ExpectedOutcome::Rejected(RejectionKind::InvalidLifecycleState);
            }
            let dest = name
                .clone()
                .unwrap_or_else(|| format!("{source}-clone{}", src_vm.clone_count + 1));
            if !is_valid_hostname(&dest) {
                return ExpectedOutcome::Rejected(RejectionKind::InvalidResources);
            }
            if state.vms.contains_key(&dest) {
                return ExpectedOutcome::Rejected(RejectionKind::NameAlreadyExists);
            }
            let cloned_spec = src_vm.spec.clone();
            if let Some(src_mut) = state.vms.get_mut(source) {
                src_mut.clone_count += 1;
            }
            state.deleted_vms.remove(&dest);
            state.vms.insert(dest, VmState::new_cloned(cloned_spec));
            ExpectedOutcome::Success
        }
        MultipassAction::Start { targets } => {
            let Ok(resolved) = resolve_operative_targets(state, targets) else {
                return ExpectedOutcome::Rejected(RejectionKind::MissingInstance);
            };
            for name in resolved {
                if let Some(vm) = state.vms.get_mut(&name) {
                    match vm.lifecycle {
                        LifecycleState::Stopped => {
                            vm.lifecycle = LifecycleState::Running;
                            vm.boot_era += 1;
                            vm.dirty_since_snapshot = true;
                        }
                        LifecycleState::Suspended => {
                            vm.lifecycle = LifecycleState::Running;
                            vm.dirty_since_snapshot = true;
                        }
                        LifecycleState::Running => {}
                    }
                }
            }
            ExpectedOutcome::Success
        }
        MultipassAction::Stop { targets, force } => {
            let Ok(resolved) = resolve_operative_targets(state, targets) else {
                return ExpectedOutcome::Rejected(RejectionKind::MissingInstance);
            };
            // `cmd_vms` in `daemon.cpp` executes in positional order with `fail_early = true`.
            for name in resolved {
                if let Some(vm) = state.vms.get_mut(&name) {
                    if *force {
                        vm.lifecycle = LifecycleState::Stopped;
                    } else {
                        match vm.lifecycle {
                            LifecycleState::Running | LifecycleState::Stopped => {
                                vm.lifecycle = LifecycleState::Stopped;
                            }
                            LifecycleState::Suspended => {
                                return ExpectedOutcome::Rejected(
                                    RejectionKind::InvalidLifecycleState,
                                );
                            }
                        }
                    }
                }
            }
            ExpectedOutcome::Success
        }
        MultipassAction::Suspend { targets } => {
            let Ok(resolved) = resolve_operative_targets(state, targets) else {
                return ExpectedOutcome::Rejected(RejectionKind::MissingInstance);
            };
            for name in resolved {
                if let Some(vm) = state.vms.get_mut(&name)
                    && vm.lifecycle == LifecycleState::Running
                {
                    vm.lifecycle = LifecycleState::Suspended;
                }
            }
            ExpectedOutcome::Success
        }
        MultipassAction::Restart {
            targets,
            running_only,
        } => {
            // `select_instances_and_react` (`daemon.cpp:2699-2706`) validates all targets upfront.
            let Ok(resolved) = resolve_operative_targets(state, targets) else {
                return ExpectedOutcome::Rejected(RejectionKind::MissingInstance);
            };
            if !*running_only {
                for name in resolved {
                    if let Some(vm) = state.vms.get_mut(&name) {
                        vm.lifecycle = LifecycleState::Running;
                        vm.boot_era += 1;
                        vm.dirty_since_snapshot = true;
                    }
                }
                ExpectedOutcome::Success
            } else {
                // `cmd_vms(..., /*fail_early=*/false)` (`daemon.cpp:2773`, `reboot_vm:3978`):
                // every Running target reboots, while any non-running target causes
                // `FAILED_PRECONDITION: Instance '<name>' is not running`.
                let mut any_not_running = false;
                for name in resolved {
                    if let Some(vm) = state.vms.get_mut(&name) {
                        if vm.lifecycle == LifecycleState::Running {
                            vm.boot_era += 1;
                            vm.dirty_since_snapshot = true;
                        } else {
                            any_not_running = true;
                        }
                    }
                }
                if any_not_running {
                    ExpectedOutcome::Rejected(RejectionKind::InvalidLifecycleState)
                } else {
                    ExpectedOutcome::Success
                }
            }
        }
        MultipassAction::DeleteInstances { targets, force } => {
            let Ok(resolved) = resolve_operative_targets(state, targets) else {
                return ExpectedOutcome::Rejected(RejectionKind::MissingInstance);
            };
            // In `daemon.cpp:2834`, `confirmed` is true if `force` OR selection is empty!
            if !*force && !resolved.is_empty() {
                return ExpectedOutcome::Rejected(RejectionKind::ConfirmationUnavailable);
            }
            for name in resolved {
                if state.vms.remove(&name).is_some() {
                    state.deleted_vms.insert(name);
                }
            }
            ExpectedOutcome::Success
        }
        MultipassAction::DeleteSnapshot {
            vm,
            snapshot,
            force,
        } => {
            let Some(vm_state) = state.vms.get_mut(vm) else {
                return ExpectedOutcome::Rejected(RejectionKind::MissingInstance);
            };
            // `verify_snapshot_picks` (`daemon.cpp:2832`) runs before confirmation check!
            let Some(target_snap) = vm_state.snapshots.get(snapshot).cloned() else {
                return ExpectedOutcome::Rejected(RejectionKind::MissingSnapshot);
            };
            if !*force {
                return ExpectedOutcome::Rejected(RejectionKind::ConfirmationUnavailable);
            }
            let new_parent = target_snap.parent;
            for other in vm_state.snapshots.values_mut() {
                if other.parent.as_deref() == Some(snapshot.as_str()) {
                    other.parent = new_parent.clone();
                }
            }
            if vm_state.head_snapshot.as_deref() == Some(snapshot.as_str()) {
                vm_state.head_snapshot = new_parent;
                vm_state.dirty_since_snapshot = true;
            }
            vm_state.snapshots.remove(snapshot);
            ExpectedOutcome::Success
        }
        MultipassAction::Snapshot {
            vm,
            name,
            comment,
            restart,
        } => {
            if let Some(explicit_name) = name
                && !explicit_name.is_empty()
                && !is_valid_hostname(explicit_name)
            {
                if state.vms.contains_key(vm) {
                    return ExpectedOutcome::Rejected(RejectionKind::InvalidResources);
                }
                return ExpectedOutcome::Rejected(RejectionKind::MissingInstance);
            }

            let Some(vm_state) = state.vms.get_mut(vm) else {
                return ExpectedOutcome::Rejected(RejectionKind::MissingInstance);
            };

            if vm_state.lifecycle != LifecycleState::Stopped && !*restart {
                return ExpectedOutcome::Rejected(RejectionKind::ConfirmationUnavailable);
            }

            let eff_name = match name {
                Some(explicit) if !explicit.is_empty() => explicit.clone(),
                _ => format!("snapshot{}", vm_state.total_snapshots_taken + 1),
            };

            if vm_state.snapshots.contains_key(&eff_name) {
                // `daemon.cpp:3260-3281`: when `--restart` is true, the VM was shut down
                // (resumed first if suspended), `take_snapshot` failed with `SnapshotNameTaken`,
                // and `snapshot_restart_vm` still starts the VM back up (`boot_era += 1`)!
                if *restart {
                    vm_state.lifecycle = LifecycleState::Running;
                    vm_state.boot_era += 1;
                    vm_state.dirty_since_snapshot = true;
                }
                return ExpectedOutcome::Rejected(RejectionKind::SnapshotNameTaken);
            }

            let snap = SnapshotState {
                name: eff_name.clone(),
                parent: vm_state.head_snapshot.clone(),
                comment: comment.clone().unwrap_or_default(),
                spec: vm_state.spec.clone(),
            };
            vm_state.snapshots.insert(eff_name.clone(), snap);
            vm_state.head_snapshot = Some(eff_name);
            vm_state.total_snapshots_taken += 1;

            if *restart {
                vm_state.lifecycle = LifecycleState::Running;
                vm_state.boot_era += 1;
                vm_state.dirty_since_snapshot = true;
            } else {
                vm_state.lifecycle = LifecycleState::Stopped;
                vm_state.dirty_since_snapshot = false;
            }
            ExpectedOutcome::Success
        }
        MultipassAction::Restore {
            vm,
            snapshot,
            destructive,
        } => {
            // Matches `Daemon::restore` (`daemon.cpp:3295-3367`) & `restore_snapshot`
            // (`base_virtual_machine.cpp:990-1031`) in exact check order:
            let Some(vm_state) = state.vms.get_mut(vm) else {
                return ExpectedOutcome::Rejected(RejectionKind::MissingInstance);
            };
            let Some(target_snap) = vm_state.snapshots.get(snapshot).cloned() else {
                return ExpectedOutcome::Rejected(RejectionKind::MissingSnapshot);
            };
            if vm_state.lifecycle != LifecycleState::Stopped {
                return ExpectedOutcome::Rejected(RejectionKind::InvalidLifecycleState);
            }
            if !*destructive {
                return ExpectedOutcome::Rejected(RejectionKind::ConfirmationUnavailable);
            }
            vm_state.spec = target_snap.spec;
            vm_state.head_snapshot = Some(snapshot.clone());
            vm_state.dirty_since_snapshot = false;
            ExpectedOutcome::Success
        }
    }
}

/// Resolves targets in positional order with deduplication (`daemon.cpp:663-679`),
/// failing atomically if any explicit target does not exist.
pub(crate) fn resolve_operative_targets(
    state: &MultipassState,
    targets: &TargetSelector,
) -> Result<Vec<String>, ()> {
    match targets {
        TargetSelector::All => Ok(state.existing_vm_names()),
        TargetSelector::Names(names) => {
            let mut seen = HashSet::new();
            let mut ordered = Vec::new();
            for name in names {
                if !state.vms.contains_key(name) {
                    return Err(());
                }
                if seen.insert(name.clone()) {
                    ordered.push(name.clone());
                }
            }
            Ok(ordered)
        }
    }
}

/// Matches Multipass's `mp::utils::valid_hostname` (`src/utils/utils.cpp:183-189`):
/// `^([a-zA-Z]|[a-zA-Z][a-zA-Z0-9-]*[a-zA-Z0-9])$` (non-empty, starts with ASCII letter,
/// ends with ASCII alphanumeric, all bytes ASCII alphanumeric or `-`, no length cap).
pub fn is_valid_hostname(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let bytes = name.as_bytes();
    if !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    if !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}
