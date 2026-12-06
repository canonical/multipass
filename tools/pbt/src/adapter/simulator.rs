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

use crate::adapter::{
    ActualOutcome, AdapterError, CommandReceipt, EnvironmentMetadata, MultipassAdapter,
    ObservationBundle,
};
use crate::model::{
    DetailedSnapshotObs, ExpectedOutcome, InfoEntryObs, LifecycleState, ListEntryObs, ModelConfig,
    MultipassAction, MultipassState, RawObservation, RejectionKind, ResourceSettingsObs,
    TargetSelector, VmState, predict,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SimulatorFault {
    SilentForceStopFailureOnRunning,
    ResumeRotatesBootId,
    ColdStartReusesBootId,
    BrokenSnapshotReparenting,
    DuplicateRestartSkipsReboot,
    SwallowedMissingInstanceInBatch,
    GhostDeletedInstance,
    RestartPreservesBootId,
    RestoreLeavesHeadUnchanged,
    CloneCopiesSnapshots,
}

impl SimulatorFault {
    pub const ALL: [Self; 10] = [
        Self::SilentForceStopFailureOnRunning,
        Self::ResumeRotatesBootId,
        Self::ColdStartReusesBootId,
        Self::BrokenSnapshotReparenting,
        Self::DuplicateRestartSkipsReboot,
        Self::SwallowedMissingInstanceInBatch,
        Self::GhostDeletedInstance,
        Self::RestartPreservesBootId,
        Self::RestoreLeavesHeadUnchanged,
        Self::CloneCopiesSnapshots,
    ];

    pub fn cli_name(&self) -> &'static str {
        match self {
            Self::SilentForceStopFailureOnRunning => "force-stop-hang",
            Self::ResumeRotatesBootId => "resume-rotates-boot-id",
            Self::ColdStartReusesBootId => "cold-start-reuses-boot-id",
            Self::BrokenSnapshotReparenting => "broken-snapshot-reparent",
            Self::DuplicateRestartSkipsReboot => "dup-restart-no-reboot",
            Self::SwallowedMissingInstanceInBatch => "batch-swallows-missing",
            Self::GhostDeletedInstance => "ghost-deleted-vm",
            Self::RestartPreservesBootId => "restart-preserves-boot-id",
            Self::RestoreLeavesHeadUnchanged => "restore-stale-head",
            Self::CloneCopiesSnapshots => "clone-copies-snapshots",
        }
    }
}

impl fmt::Display for SimulatorFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.cli_name())
    }
}

impl FromStr for SimulatorFault {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "force-stop-hang" | "SilentForceStopFailureOnRunning" => {
                Ok(Self::SilentForceStopFailureOnRunning)
            }
            "resume-rotates-boot-id" | "ResumeRotatesBootId" => Ok(Self::ResumeRotatesBootId),
            "cold-start-reuses-boot-id" | "ColdStartReusesBootId" => {
                Ok(Self::ColdStartReusesBootId)
            }
            "broken-snapshot-reparent" | "BrokenSnapshotReparenting" => {
                Ok(Self::BrokenSnapshotReparenting)
            }
            "dup-restart-no-reboot" | "DuplicateRestartSkipsReboot" => {
                Ok(Self::DuplicateRestartSkipsReboot)
            }
            "batch-swallows-missing" | "SwallowedMissingInstanceInBatch" => {
                Ok(Self::SwallowedMissingInstanceInBatch)
            }
            "ghost-deleted-vm" | "GhostDeletedInstance" => Ok(Self::GhostDeletedInstance),
            "restart-preserves-boot-id" | "RestartPreservesBootId" => {
                Ok(Self::RestartPreservesBootId)
            }
            "restore-stale-head" | "RestoreLeavesHeadUnchanged" => {
                Ok(Self::RestoreLeavesHeadUnchanged)
            }
            "clone-copies-snapshots" | "CloneCopiesSnapshots" => Ok(Self::CloneCopiesSnapshots),
            other => Err(format!(
                "unknown simulator fault '{other}' (expected one of: force-stop-hang, resume-rotates-boot-id, cold-start-reuses-boot-id, broken-snapshot-reparent, dup-restart-no-reboot, batch-swallows-missing, ghost-deleted-vm, restart-preserves-boot-id, restore-stale-head, clone-copies-snapshots, or none)"
            )),
        }
    }
}

/// Fast in-memory hypervisor and daemon simulator with independent guest kernel `boot_id`
/// simulation and optional deterministic fault injection.
#[derive(Debug, Clone)]
pub struct SimulatedAdapter {
    sim_state: MultipassState,
    active_boot_uuids: BTreeMap<String, String>,
    last_boot_uuids: BTreeMap<String, String>,
    next_uuid_seq: u64,
    fault: Option<SimulatorFault>,
}

impl Default for SimulatedAdapter {
    fn default() -> Self {
        Self::new(None)
    }
}

impl SimulatedAdapter {
    pub fn new(fault: Option<SimulatorFault>) -> Self {
        Self {
            sim_state: MultipassState::new(),
            active_boot_uuids: BTreeMap::new(),
            last_boot_uuids: BTreeMap::new(),
            next_uuid_seq: 1,
            fault,
        }
    }

    pub fn fault(&self) -> Option<SimulatorFault> {
        self.fault
    }

    pub fn set_fault(&mut self, fault: Option<SimulatorFault>) {
        self.fault = fault;
    }

    fn mint_uuid(&mut self) -> String {
        let seq = self.next_uuid_seq;
        self.next_uuid_seq += 1;
        format!("00000000-0000-4000-8000-{seq:012x}")
    }

    fn apply_clean_action(&mut self, action: &MultipassAction) -> ActualOutcome {
        let pre_state = self.sim_state.clone();
        let prediction = predict(&pre_state, action);
        self.sim_state = prediction.next_state;

        // Update simulated hypervisor kernel `boot_id` state independently of `boot_era`:
        match action {
            MultipassAction::Launch { vm, .. } => {
                if prediction.outcome == ExpectedOutcome::Success {
                    let uuid = self.mint_uuid();
                    self.active_boot_uuids.insert(vm.clone(), uuid.clone());
                    self.last_boot_uuids.insert(vm.clone(), uuid);
                }
            }
            MultipassAction::Clone { .. } => {
                // Source is Stopped and the new clone starts Stopped with no boot history yet.
            }
            MultipassAction::Start { targets } => {
                if prediction.outcome == ExpectedOutcome::Success {
                    let names = resolve_names(&pre_state, targets);
                    for name in names {
                        match pre_state.vms.get(&name).map(|v| v.lifecycle) {
                            Some(LifecycleState::Stopped) => {
                                let uuid = self.mint_uuid();
                                self.active_boot_uuids.insert(name.clone(), uuid.clone());
                                self.last_boot_uuids.insert(name, uuid);
                            }
                            Some(LifecycleState::Suspended | LifecycleState::Running) | None => {
                                // Resuming from Suspended or idempotent Running keeps active RAM UUID.
                            }
                        }
                    }
                }
            }
            MultipassAction::Stop { .. } => {
                for (vm_name, vm_after) in &self.sim_state.vms {
                    if vm_after.lifecycle == LifecycleState::Stopped {
                        self.active_boot_uuids.remove(vm_name);
                    }
                }
            }
            MultipassAction::Suspend { .. } => {
                // Suspended VM preserves `active_boot_uuids[vm]` in saved memory image.
            }
            MultipassAction::Restart {
                targets,
                running_only,
            } => {
                // Independent of `boot_era`: validate atomic selection on `pre_state` first;
                // then mint fresh UUIDs for all resolved targets (`!running_only`) or only those
                // that were `Running` in `pre_state` (`running_only`, `fail_early = false`).
                if let Some(resolved) = resolve_operative_names_dedup(&pre_state, targets) {
                    for name in resolved {
                        let should_reboot = if !*running_only {
                            true
                        } else {
                            pre_state
                                .vms
                                .get(&name)
                                .is_some_and(|v| v.lifecycle == LifecycleState::Running)
                        };
                        if should_reboot {
                            let uuid = self.mint_uuid();
                            self.active_boot_uuids.insert(name.clone(), uuid.clone());
                            self.last_boot_uuids.insert(name, uuid);
                        }
                    }
                }
            }
            MultipassAction::DeleteInstances { .. } => {
                self.active_boot_uuids
                    .retain(|vm_name, _| self.sim_state.vms.contains_key(vm_name));
                self.last_boot_uuids
                    .retain(|vm_name, _| self.sim_state.vms.contains_key(vm_name));
            }
            MultipassAction::DeleteSnapshot { .. } => {}
            MultipassAction::Restore { .. } => {
                // Explicit no-op on both `active_boot_uuids` and `last_boot_uuids` for every
                // outcome: a successful restore requires an already-`Stopped` VM (no active UUID),
                // while a rejected restore on a `Running` or `Suspended` VM leaves its active
                // guest `boot_id` untouched.
            }
            MultipassAction::Snapshot { vm, restart, .. } => {
                // Both `Success` with `restart: true` AND `Rejected(SnapshotNameTaken)` with
                // `restart: true` stop the VM and cold-boot it into a fresh kernel session.
                if *restart
                    && self
                        .sim_state
                        .vms
                        .get(vm)
                        .is_some_and(|v| v.lifecycle == LifecycleState::Running)
                    && matches!(
                        prediction.outcome,
                        ExpectedOutcome::Success
                            | ExpectedOutcome::Rejected(RejectionKind::SnapshotNameTaken)
                    )
                {
                    let uuid = self.mint_uuid();
                    self.active_boot_uuids.insert(vm.clone(), uuid.clone());
                    self.last_boot_uuids.insert(vm.clone(), uuid);
                }
            }
        }

        expected_to_actual(prediction.outcome)
    }

    fn execute_with_fault(&mut self, action: &MultipassAction) -> (ActualOutcome, i32, String) {
        let Some(fault) = self.fault else {
            let outcome = self.apply_clean_action(action);
            return receipt_fields_for_outcome(outcome);
        };

        match fault {
            SimulatorFault::SilentForceStopFailureOnRunning => {
                if let MultipassAction::Stop {
                    targets,
                    force: true,
                } = action
                {
                    let names = resolve_names(&self.sim_state, targets);
                    let all_exist = names.iter().all(|n| self.sim_state.vms.contains_key(n));
                    let any_running = names.iter().any(|n| {
                        self.sim_state
                            .vms
                            .get(n)
                            .is_some_and(|v| v.lifecycle == LifecycleState::Running)
                    });
                    if all_exist && any_running {
                        let msg = "stop failed: The QEMU process did not finish within 5000 milliseconds after being killed";
                        return (
                            ActualOutcome::UnclassifiedFailure {
                                exit_code: 2,
                                stderr: msg.to_string(),
                            },
                            2,
                            format!("{msg}\n"),
                        );
                    }
                }
                receipt_fields_for_outcome(self.apply_clean_action(action))
            }

            SimulatorFault::ResumeRotatesBootId => {
                let pre_state = self.sim_state.clone();
                let outcome = self.apply_clean_action(action);
                if outcome == ActualOutcome::Success
                    && let MultipassAction::Start { targets } = action
                {
                    for name in resolve_names(&pre_state, targets) {
                        if pre_state
                            .vms
                            .get(&name)
                            .is_some_and(|v| v.lifecycle == LifecycleState::Suspended)
                        {
                            let rotated = self.mint_uuid();
                            self.active_boot_uuids.insert(name.clone(), rotated.clone());
                            self.last_boot_uuids.insert(name, rotated);
                        }
                    }
                }
                receipt_fields_for_outcome(outcome)
            }

            SimulatorFault::ColdStartReusesBootId => {
                let pre_state = self.sim_state.clone();
                let prev_last = self.last_boot_uuids.clone();
                let outcome = self.apply_clean_action(action);
                if outcome == ActualOutcome::Success
                    && let MultipassAction::Start { targets } = action
                {
                    for name in resolve_names(&pre_state, targets) {
                        if pre_state
                            .vms
                            .get(&name)
                            .is_some_and(|v| v.lifecycle == LifecycleState::Stopped)
                            && let Some(stale_uuid) = prev_last.get(&name)
                        {
                            self.active_boot_uuids
                                .insert(name.clone(), stale_uuid.clone());
                            self.last_boot_uuids.insert(name, stale_uuid.clone());
                        }
                    }
                }
                receipt_fields_for_outcome(outcome)
            }

            SimulatorFault::BrokenSnapshotReparenting => {
                let pre_state = self.sim_state.clone();
                let outcome = self.apply_clean_action(action);
                if outcome == ActualOutcome::Success
                    && let MultipassAction::DeleteSnapshot {
                        vm,
                        snapshot,
                        force: true,
                    } = action
                    && let Some(pre_vm) = pre_state.vms.get(vm)
                    && let Some(post_vm) = self.sim_state.vms.get_mut(vm)
                {
                    for (snap_name, post_snap) in &mut post_vm.snapshots {
                        if pre_vm
                            .snapshots
                            .get(snap_name)
                            .is_some_and(|s| s.parent.as_deref() == Some(snapshot.as_str()))
                        {
                            post_snap.parent = Some(snapshot.clone());
                        }
                    }
                }
                receipt_fields_for_outcome(outcome)
            }

            SimulatorFault::DuplicateRestartSkipsReboot => {
                let pre_uuids = self.active_boot_uuids.clone();
                let pre_last = self.last_boot_uuids.clone();
                let pre_state = self.sim_state.clone();
                let outcome = self.apply_clean_action(action);
                if outcome == ActualOutcome::Rejected(RejectionKind::SnapshotNameTaken)
                    && let MultipassAction::Snapshot {
                        vm, restart: true, ..
                    } = action
                    && pre_state
                        .vms
                        .get(vm)
                        .is_some_and(|v| v.lifecycle == LifecycleState::Running)
                    && let Some(old_uuid) = pre_uuids.get(vm)
                {
                    self.active_boot_uuids.insert(vm.clone(), old_uuid.clone());
                    if let Some(prev) = pre_last.get(vm) {
                        self.last_boot_uuids.insert(vm.clone(), prev.clone());
                    }
                }
                receipt_fields_for_outcome(outcome)
            }

            SimulatorFault::SwallowedMissingInstanceInBatch => {
                match action {
                    MultipassAction::Start {
                        targets: TargetSelector::Names(names),
                    } if names.len() >= 2 => {
                        let present: Vec<String> = names
                            .iter()
                            .filter(|n| self.sim_state.vms.contains_key(n.as_str()))
                            .cloned()
                            .collect();
                        if !present.is_empty() && present.len() < names.len() {
                            let filtered = MultipassAction::Start {
                                targets: TargetSelector::Names(present),
                            };
                            let outcome = self.apply_clean_action(&filtered);
                            return receipt_fields_for_outcome(outcome);
                        }
                    }
                    MultipassAction::Stop {
                        targets: TargetSelector::Names(names),
                        force,
                    } if names.len() >= 2 => {
                        let present: Vec<String> = names
                            .iter()
                            .filter(|n| self.sim_state.vms.contains_key(n.as_str()))
                            .cloned()
                            .collect();
                        if !present.is_empty() && present.len() < names.len() {
                            let filtered = MultipassAction::Stop {
                                targets: TargetSelector::Names(present),
                                force: *force,
                            };
                            let outcome = self.apply_clean_action(&filtered);
                            return receipt_fields_for_outcome(outcome);
                        }
                    }
                    _ => {}
                }
                receipt_fields_for_outcome(self.apply_clean_action(action))
            }

            SimulatorFault::GhostDeletedInstance => {
                let pre_state = self.sim_state.clone();
                let outcome = self.apply_clean_action(action);
                if outcome == ActualOutcome::Success
                    && let MultipassAction::DeleteInstances {
                        targets,
                        force: true,
                    } = action
                {
                    let deleted_names = resolve_names(&pre_state, targets);
                    for vm_name in deleted_names {
                        if let Some(pre_vm) = pre_state.vms.get(&vm_name)
                            && !pre_vm.snapshots.is_empty()
                        {
                            let ghost_vm = VmState {
                                lifecycle: LifecycleState::Stopped,
                                ..pre_vm.clone()
                            };
                            self.sim_state.vms.insert(vm_name.clone(), ghost_vm);
                            self.sim_state.deleted_vms.remove(&vm_name);
                            self.active_boot_uuids.remove(&vm_name);
                        }
                    }
                }
                receipt_fields_for_outcome(outcome)
            }

            SimulatorFault::RestartPreservesBootId => {
                let pre_uuids = self.active_boot_uuids.clone();
                let pre_last = self.last_boot_uuids.clone();
                let pre_state = self.sim_state.clone();
                let outcome = self.apply_clean_action(action);
                if outcome == ActualOutcome::Success
                    && let MultipassAction::Restart { targets, .. } = action
                {
                    for name in resolve_names(&pre_state, targets) {
                        if pre_state
                            .vms
                            .get(&name)
                            .is_some_and(|v| v.lifecycle == LifecycleState::Running)
                            && let Some(old_uuid) = pre_uuids.get(&name)
                        {
                            self.active_boot_uuids
                                .insert(name.clone(), old_uuid.clone());
                            if let Some(prev) = pre_last.get(&name) {
                                self.last_boot_uuids.insert(name, prev.clone());
                            }
                        }
                    }
                }
                receipt_fields_for_outcome(outcome)
            }

            SimulatorFault::RestoreLeavesHeadUnchanged => {
                let pre_state = self.sim_state.clone();
                let outcome = self.apply_clean_action(action);
                if outcome == ActualOutcome::Success
                    && let MultipassAction::Restore { vm, .. } = action
                    && let Some(pre_vm) = pre_state.vms.get(vm)
                    && let Some(post_vm) = self.sim_state.vms.get_mut(vm)
                {
                    post_vm.head_snapshot = pre_vm.head_snapshot.clone();
                    post_vm.spec = pre_vm.spec.clone();
                }
                receipt_fields_for_outcome(outcome)
            }
            SimulatorFault::CloneCopiesSnapshots => {
                let pre_state = self.sim_state.clone();
                let outcome = self.apply_clean_action(action);
                if outcome == ActualOutcome::Success
                    && let MultipassAction::Clone { source, name } = action
                    && let Some(pre_src) = pre_state.vms.get(source)
                    && !pre_src.snapshots.is_empty()
                {
                    let dest = name
                        .clone()
                        .unwrap_or_else(|| format!("{source}-clone{}", pre_src.clone_count + 1));
                    if let Some(post_dest) = self.sim_state.vms.get_mut(&dest) {
                        post_dest.snapshots = pre_src.snapshots.clone();
                        post_dest.head_snapshot = pre_src.head_snapshot.clone();
                        post_dest.total_snapshots_taken = pre_src.total_snapshots_taken;
                    }
                }
                receipt_fields_for_outcome(outcome)
            }
        }
    }
}

impl MultipassAdapter for SimulatedAdapter {
    fn configured_environment(&self, config: &ModelConfig) -> EnvironmentMetadata {
        EnvironmentMetadata {
            adapter_kind: "simulator".to_string(),
            multipass_client_version: Some("simulated-0.1.0".to_string()),
            multipassd_version: Some("simulated-0.1.0".to_string()),
            backend_driver: Some("simulated".to_string()),
            pinned_image: config.pinned_image.clone(),
            simulator_fault: self.fault,
            command_timeout_ms: None,
            ssh_stabilization_ms: None,
            max_output_bytes: None,
        }
    }

    fn environment_info(
        &mut self,
        config: &ModelConfig,
    ) -> Result<EnvironmentMetadata, AdapterError> {
        Ok(self.configured_environment(config))
    }

    fn reset(&mut self, config: &ModelConfig) -> Result<ObservationBundle, AdapterError> {
        self.sim_state = MultipassState::new();
        self.active_boot_uuids.clear();
        self.last_boot_uuids.clear();
        self.next_uuid_seq = 1;
        self.observe(&MultipassState::new(), config)
    }

    fn execute(
        &mut self,
        action: &MultipassAction,
        config: &ModelConfig,
    ) -> Result<CommandReceipt, AdapterError> {
        let mut argv = vec!["multipass".to_string()];
        argv.extend(action.to_cli_args(&config.pinned_image));
        let (outcome, exit_code, stderr) = self.execute_with_fault(action);
        Ok(CommandReceipt {
            argv,
            exit_code,
            stdout: String::new(),
            stderr,
            duration_ms: 0,
            outcome,
        })
    }

    fn observe(
        &mut self,
        expected_state: &MultipassState,
        config: &ModelConfig,
    ) -> Result<ObservationBundle, AdapterError> {
        let mut list_entries = BTreeMap::new();
        let mut info_entries = BTreeMap::new();
        let mut resource_settings = BTreeMap::new();
        let mut snapshots_short = BTreeMap::new();
        let mut snapshots_detailed = BTreeMap::new();
        let mut raw_boot_ids = BTreeMap::new();

        for (idx, (vm_name, vm)) in self.sim_state.vms.iter().enumerate() {
            let is_running = vm.lifecycle == LifecycleState::Running;
            let state_str = vm.lifecycle.as_cli_str().to_string();
            let ipv4 = if is_running {
                vec![format!("10.97.0.{}", (idx % 250) + 2)]
            } else {
                Vec::new()
            };

            list_entries.insert(
                vm_name.clone(),
                ListEntryObs {
                    state: state_str.clone(),
                    ipv4: ipv4.clone(),
                },
            );

            info_entries.insert(
                vm_name.clone(),
                InfoEntryObs {
                    state: state_str,
                    snapshot_count: config.supports_snapshots.then_some(vm.snapshots.len()),
                    cpu_count: if is_running {
                        vm.spec.formatted_cpus()
                    } else {
                        String::new()
                    },
                    ipv4,
                    memory_total_bytes: is_running.then_some(vm.spec.memory_mib * 1024 * 1024),
                },
            );

            resource_settings.insert(
                vm_name.clone(),
                ResourceSettingsObs {
                    cpus: vm.spec.formatted_cpus(),
                    memory: vm.spec.formatted_memory(),
                    disk: vm.spec.formatted_disk(),
                },
            );

            if config.supports_snapshots && !vm.snapshots.is_empty() {
                let mut vm_short = BTreeMap::new();
                let mut vm_det = BTreeMap::new();
                for (snap_name, snap) in &vm.snapshots {
                    let parent = snap.parent.clone().unwrap_or_default();
                    vm_short.insert(snap_name.clone(), (parent.clone(), snap.comment.clone()));
                    vm_det.insert(
                        snap_name.clone(),
                        DetailedSnapshotObs {
                            parent,
                            comment: snap.comment.clone(),
                            children: vm.children_of(snap_name),
                            cpu_count: snap.spec.formatted_cpus(),
                            memory_size: snap.spec.formatted_memory(),
                            disk_space: snap.spec.formatted_disk(),
                        },
                    );
                }
                snapshots_short.insert(vm_name.clone(), vm_short);
                snapshots_detailed.insert(vm_name.clone(), vm_det);
            }

            if is_running
                && expected_state
                    .vms
                    .get(vm_name)
                    .is_some_and(|e| e.lifecycle == LifecycleState::Running)
                && let Some(uuid) = self.active_boot_uuids.get(vm_name)
            {
                raw_boot_ids.insert(vm_name.clone(), uuid.clone());
            }
        }

        let mut deleted_info_missing = BTreeMap::new();
        for deleted_vm in &expected_state.deleted_vms {
            let is_missing = !self.sim_state.vms.contains_key(deleted_vm);
            deleted_info_missing.insert(deleted_vm.clone(), is_missing);
        }

        Ok(ObservationBundle {
            raw: RawObservation {
                list_entries,
                info_entries,
                deleted_info_missing,
                resource_settings,
                snapshots_short,
                snapshots_detailed,
                raw_boot_ids,
            },
            stabilization_polls: Vec::new(),
            duration_ms: 0,
        })
    }
}

fn resolve_names(state: &MultipassState, targets: &TargetSelector) -> Vec<String> {
    match targets {
        TargetSelector::Names(names) => names.clone(),
        TargetSelector::All => state.existing_vm_names(),
    }
}

fn resolve_operative_names_dedup(
    state: &MultipassState,
    targets: &TargetSelector,
) -> Option<Vec<String>> {
    match targets {
        TargetSelector::All => Some(state.existing_vm_names()),
        TargetSelector::Names(names) => {
            let mut seen = HashSet::new();
            let mut ordered = Vec::new();
            for name in names {
                if !state.vms.contains_key(name) {
                    return None;
                }
                if seen.insert(name.clone()) {
                    ordered.push(name.clone());
                }
            }
            Some(ordered)
        }
    }
}

fn expected_to_actual(expected: ExpectedOutcome) -> ActualOutcome {
    match expected {
        ExpectedOutcome::Success => ActualOutcome::Success,
        ExpectedOutcome::Rejected(kind) => ActualOutcome::Rejected(kind),
    }
}

fn receipt_fields_for_outcome(outcome: ActualOutcome) -> (ActualOutcome, i32, String) {
    match &outcome {
        ActualOutcome::Success => (outcome, 0, String::new()),
        ActualOutcome::Rejected(kind) => {
            let msg = format!("simulated rejection: {kind}\n");
            (outcome, 2, msg)
        }
        ActualOutcome::UnclassifiedFailure { exit_code, stderr } => {
            let code = *exit_code;
            let err = format!("{stderr}\n");
            (outcome, code, err)
        }
    }
}
