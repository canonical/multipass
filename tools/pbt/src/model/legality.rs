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

use crate::model::action::{MultipassAction, ScenarioClass, TargetSelector};
use crate::model::predict::{ExpectedOutcome, TransitionPrediction, is_valid_hostname};
use crate::model::schema::{
    ActionSchema, CloneNamingSchema, InvalidResourceKind, SingleVmTargetSchema,
    SnapshotNamingSchema, SnapshotTargetSchema, TargetSchema,
};
use crate::model::state::{LifecycleState, ModelConfig, MultipassState, VmState};

/// Pure enumeration of all available `ActionSchema`s from `state` under `config`.
/// Consumes zero randomness and allocates zero names, making repeated calls 100% deterministic.
pub fn action_schemas(state: &MultipassState, config: &ModelConfig) -> Vec<ActionSchema> {
    let mut schemas = Vec::new();
    let instance_count = state.instance_count();
    let running_count = state.running_count();
    let existing_names = state.existing_vm_names();

    emit_launch_schemas(
        instance_count,
        running_count,
        &existing_names,
        config,
        &mut schemas,
    );
    emit_clone_schemas(state, instance_count, config, &mut schemas);
    emit_single_lifecycle_schemas(state, config, running_count, &mut schemas);

    if config.enable_multi_target {
        emit_batch_schemas(state, config, running_count, &existing_names, &mut schemas);
    }

    if config.include_negative {
        emit_missing_target_schemas(state, config, &existing_names, &mut schemas);
    }

    if config.supports_snapshots {
        emit_snapshot_and_restore_schemas(state, config, running_count, &mut schemas);
    }

    schemas
}

/// Authoritative per-step legality check from `pre_state` under `config`, co-located with
/// `action_schemas` so generation rules and offline shrink/replay validation never drift apart.
pub fn check_action_legality(
    pre_state: &MultipassState,
    action: &MultipassAction,
    pred: &TransitionPrediction,
    config: &ModelConfig,
) -> Result<(), String> {
    // 1. Structural syntax and capability-flag checks
    match action {
        MultipassAction::Launch { vm, .. } => {
            if vm.trim().is_empty() {
                return Err("launch instance name must not be empty".to_string());
            }
        }
        MultipassAction::Clone { source, name } => {
            if source.trim().is_empty() {
                return Err("clone source instance name must not be empty".to_string());
            }
            if let Some(explicit) = name
                && explicit.trim().is_empty()
            {
                return Err("explicit clone `--name` must not be empty".to_string());
            }
        }
        MultipassAction::Start { targets }
        | MultipassAction::Restart { targets, .. }
        | MultipassAction::DeleteInstances { targets, .. } => {
            validate_targets_syntax(targets, config)?;
        }
        MultipassAction::Stop { targets, force } => {
            validate_targets_syntax(targets, config)?;
            if !*force && matches!(targets, TargetSelector::All) {
                let any_running = pre_state
                    .vms
                    .values()
                    .any(|v| v.lifecycle == LifecycleState::Running);
                let any_suspended = pre_state
                    .vms
                    .values()
                    .any(|v| v.lifecycle == LifecycleState::Suspended);
                if any_running && any_suspended {
                    return Err(
                        "graceful `stop --all` is forbidden when Running and Suspended instances coexist"
                            .to_string(),
                    );
                }
            }
        }
        MultipassAction::Suspend { targets } => {
            if !config.supports_suspend {
                return Err("`suspend` capability is disabled by ModelConfig".to_string());
            }
            validate_targets_syntax(targets, config)?;
        }
        MultipassAction::DeleteSnapshot { vm, snapshot, .. } => {
            if !config.supports_snapshots {
                return Err("`snapshots` capability is disabled by ModelConfig".to_string());
            }
            if vm.trim().is_empty() || snapshot.trim().is_empty() {
                return Err("DeleteSnapshot requires non-empty VM and snapshot names".to_string());
            }
            if let Some(vm_state) = pre_state.vms.get(vm)
                && vm_state.lifecycle != LifecycleState::Stopped
            {
                return Err(format!(
                    "DeleteSnapshot on existing VM '{vm}' requires Stopped state (found {:?})",
                    vm_state.lifecycle
                ));
            }
        }
        MultipassAction::Snapshot { vm, name, .. } => {
            if !config.supports_snapshots {
                return Err("`snapshots` capability is disabled by ModelConfig".to_string());
            }
            if vm.trim().is_empty() {
                return Err("Snapshot requires a non-empty VM name".to_string());
            }
            if let Some(explicit) = name
                && explicit.trim().is_empty()
            {
                return Err("explicit Snapshot `--name` must not be empty".to_string());
            }
        }
        MultipassAction::Restore { vm, snapshot, .. } => {
            if !config.supports_snapshots {
                return Err("`snapshots` capability is disabled by ModelConfig".to_string());
            }
            if vm.trim().is_empty() || snapshot.trim().is_empty() {
                return Err("Restore requires non-empty VM and snapshot names".to_string());
            }
        }
    }

    // 2. Scenario-class scope flags (`include_negative`, `include_idempotent`)
    if matches!(pred.outcome, ExpectedOutcome::Rejected(_)) && !config.include_negative {
        return Err(format!(
            "negative action ({}) is disabled by ModelConfig (`include_negative = false`)",
            pred.outcome
        ));
    }
    if pred.outcome == ExpectedOutcome::Success
        && pred.next_state == *pre_state
        && !config.include_idempotent
    {
        return Err(
            "idempotent no-op action is disabled by ModelConfig (`include_idempotent = false`)"
                .to_string(),
        );
    }

    // 3. Capacity & parameter bounds
    if pred.next_state.instance_count() > config.max_instances {
        return Err(format!(
            "instance count {} exceeds max_instances {}",
            pred.next_state.instance_count(),
            config.max_instances
        ));
    }
    if pred.next_state.running_count() > config.max_running_instances {
        return Err(format!(
            "running count {} exceeds max_running_instances {}",
            pred.next_state.running_count(),
            config.max_running_instances
        ));
    }

    if let MultipassAction::Launch { spec, .. } = action
        && pred.outcome == ExpectedOutcome::Success
    {
        if !(config.min_cpus..=config.max_cpus).contains(&spec.cpus) {
            return Err(format!(
                "launch cpus {} outside configured range {}..={}",
                spec.cpus, config.min_cpus, config.max_cpus
            ));
        }
        if !(config.min_memory_mib..=config.max_memory_mib).contains(&spec.memory_mib) {
            return Err(format!(
                "launch memory_mib {} outside configured range {}..={}",
                spec.memory_mib, config.min_memory_mib, config.max_memory_mib
            ));
        }
        if !(config.min_disk_mib..=config.max_disk_mib).contains(&spec.disk_mib) {
            return Err(format!(
                "launch disk_mib {} outside configured range {}..={}",
                spec.disk_mib, config.min_disk_mib, config.max_disk_mib
            ));
        }
    }

    if let MultipassAction::Snapshot { vm, .. } = action
        && pred.outcome == ExpectedOutcome::Success
        && let Some(prev_vm) = pre_state.vms.get(vm)
        && prev_vm.snapshots.len() >= config.max_snapshots_per_vm
    {
        return Err(format!(
            "snapshot count on '{vm}' exceeds max_snapshots_per_vm {}",
            config.max_snapshots_per_vm
        ));
    }

    Ok(())
}

fn validate_targets_syntax(targets: &TargetSelector, config: &ModelConfig) -> Result<(), String> {
    match targets {
        TargetSelector::Names(names) => {
            if names.is_empty() {
                return Err(
                    "TargetSelector::Names must contain at least one instance name".to_string(),
                );
            }
            if names.iter().any(|n| n.trim().is_empty()) {
                return Err("instance target name must not be empty".to_string());
            }
            if !config.enable_multi_target && names.len() >= 2 {
                return Err(
                    "multi-target explicit Names list is disabled by ModelConfig".to_string(),
                );
            }
        }
        TargetSelector::All => {
            if !config.enable_multi_target {
                return Err("`--all` target selector is disabled by ModelConfig".to_string());
            }
        }
    }
    Ok(())
}

fn emit_clone_schemas(
    state: &MultipassState,
    instance_count: usize,
    config: &ModelConfig,
    schemas: &mut Vec<ActionSchema>,
) {
    let has_capacity = instance_count < config.max_instances;

    for (vm_name, vm) in &state.vms {
        if vm.lifecycle == LifecycleState::Stopped {
            let auto_name = format!("{vm_name}-clone{}", vm.clone_count + 1);
            let auto_available =
                is_valid_hostname(&auto_name) && !state.vms.contains_key(&auto_name);

            if has_capacity {
                schemas.push(ActionSchema::Clone {
                    class: ScenarioClass::Valid,
                    source: SingleVmTargetSchema::Existing(vm_name.clone()),
                    naming: CloneNamingSchema::FreshCustom,
                });
                if auto_available {
                    schemas.push(ActionSchema::Clone {
                        class: ScenarioClass::Valid,
                        source: SingleVmTargetSchema::Existing(vm_name.clone()),
                        naming: CloneNamingSchema::Auto,
                    });
                }
            }

            if config.include_negative {
                if !auto_available {
                    schemas.push(ActionSchema::Clone {
                        class: ScenarioClass::Negative,
                        source: SingleVmTargetSchema::Existing(vm_name.clone()),
                        naming: CloneNamingSchema::Auto,
                    });
                }
                schemas.push(ActionSchema::Clone {
                    class: ScenarioClass::Negative,
                    source: SingleVmTargetSchema::Existing(vm_name.clone()),
                    naming: CloneNamingSchema::Duplicate(vm_name.clone()),
                });
                schemas.push(ActionSchema::Clone {
                    class: ScenarioClass::Negative,
                    source: SingleVmTargetSchema::Existing(vm_name.clone()),
                    naming: CloneNamingSchema::Invalid,
                });
            }
        } else if config.include_negative {
            schemas.push(ActionSchema::Clone {
                class: ScenarioClass::Negative,
                source: SingleVmTargetSchema::Existing(vm_name.clone()),
                naming: CloneNamingSchema::Auto,
            });
        }
    }

    if config.include_negative {
        schemas.push(ActionSchema::Clone {
            class: ScenarioClass::Negative,
            source: SingleVmTargetSchema::FreshMissing,
            naming: CloneNamingSchema::Auto,
        });
        for deleted in &state.deleted_vms {
            schemas.push(ActionSchema::Clone {
                class: ScenarioClass::Negative,
                source: SingleVmTargetSchema::Deleted(deleted.clone()),
                naming: CloneNamingSchema::Auto,
            });
        }
    }
}

fn emit_launch_schemas(
    instance_count: usize,
    running_count: usize,
    existing_names: &[String],
    config: &ModelConfig,
    schemas: &mut Vec<ActionSchema>,
) {
    if instance_count < config.max_instances && running_count < config.max_running_instances {
        schemas.push(ActionSchema::LaunchValid);
    }
    if config.include_negative {
        for existing_vm in existing_names {
            schemas.push(ActionSchema::LaunchDuplicateName {
                existing_vm: existing_vm.clone(),
            });
        }
        for kind in [
            InvalidResourceKind::ZeroCpus,
            InvalidResourceKind::BelowMinMemory,
            InvalidResourceKind::BelowMinDisk,
        ] {
            schemas.push(ActionSchema::LaunchInvalidResources { kind });
        }
    }
}

fn emit_single_lifecycle_schemas(
    state: &MultipassState,
    config: &ModelConfig,
    running_count: usize,
    schemas: &mut Vec<ActionSchema>,
) {
    for (vm_name, vm_state) in &state.vms {
        let single = TargetSchema::Existing(vec![vm_name.clone()]);

        // Start
        match vm_state.lifecycle {
            LifecycleState::Stopped | LifecycleState::Suspended => {
                if running_count < config.max_running_instances {
                    schemas.push(ActionSchema::Start {
                        class: ScenarioClass::Valid,
                        targets: single.clone(),
                    });
                }
            }
            LifecycleState::Running if config.include_idempotent => {
                schemas.push(ActionSchema::Start {
                    class: ScenarioClass::Idempotent,
                    targets: single.clone(),
                });
            }
            LifecycleState::Running => {}
        }

        // Stop (graceful)
        match vm_state.lifecycle {
            LifecycleState::Running => schemas.push(ActionSchema::Stop {
                class: ScenarioClass::Valid,
                targets: single.clone(),
                force: false,
            }),
            LifecycleState::Stopped if config.include_idempotent => {
                schemas.push(ActionSchema::Stop {
                    class: ScenarioClass::Idempotent,
                    targets: single.clone(),
                    force: false,
                });
            }
            LifecycleState::Suspended if config.include_negative => {
                schemas.push(ActionSchema::Stop {
                    class: ScenarioClass::Negative,
                    targets: single.clone(),
                    force: false,
                });
            }
            LifecycleState::Stopped | LifecycleState::Suspended => {}
        }

        // Stop (--force)
        match vm_state.lifecycle {
            LifecycleState::Running | LifecycleState::Suspended => {
                schemas.push(ActionSchema::Stop {
                    class: ScenarioClass::Valid,
                    targets: single.clone(),
                    force: true,
                });
            }
            LifecycleState::Stopped if config.include_idempotent => {
                schemas.push(ActionSchema::Stop {
                    class: ScenarioClass::Idempotent,
                    targets: single.clone(),
                    force: true,
                });
            }
            LifecycleState::Stopped => {}
        }

        // Suspend
        if config.supports_suspend {
            match vm_state.lifecycle {
                LifecycleState::Running => schemas.push(ActionSchema::Suspend {
                    class: ScenarioClass::Valid,
                    targets: single.clone(),
                }),
                LifecycleState::Stopped | LifecycleState::Suspended
                    if config.include_idempotent =>
                {
                    schemas.push(ActionSchema::Suspend {
                        class: ScenarioClass::Idempotent,
                        targets: single.clone(),
                    });
                }
                LifecycleState::Stopped | LifecycleState::Suspended => {}
            }
        }

        // Restart (standard & `--running-only`)
        let newly_running = usize::from(vm_state.lifecycle != LifecycleState::Running);
        if running_count + newly_running <= config.max_running_instances {
            schemas.push(ActionSchema::Restart {
                class: ScenarioClass::Valid,
                targets: single.clone(),
                running_only: false,
            });
        }
        match vm_state.lifecycle {
            LifecycleState::Running => schemas.push(ActionSchema::Restart {
                class: ScenarioClass::Valid,
                targets: single.clone(),
                running_only: true,
            }),
            LifecycleState::Stopped | LifecycleState::Suspended if config.include_negative => {
                schemas.push(ActionSchema::Restart {
                    class: ScenarioClass::Negative,
                    targets: single.clone(),
                    running_only: true,
                });
            }
            LifecycleState::Stopped | LifecycleState::Suspended => {}
        }

        // Delete instance
        schemas.push(ActionSchema::DeleteInstances {
            class: ScenarioClass::Valid,
            targets: single.clone(),
            force: true,
        });
        if config.include_negative {
            schemas.push(ActionSchema::DeleteInstances {
                class: ScenarioClass::Negative,
                targets: single,
                force: false,
            });
        }
    }
}

fn emit_batch_schemas(
    state: &MultipassState,
    config: &ModelConfig,
    running_count: usize,
    existing_names: &[String],
    schemas: &mut Vec<ActionSchema>,
) {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for window in existing_names.windows(2) {
        pairs.push((window[0].clone(), window[1].clone()));
        pairs.push((window[1].clone(), window[0].clone()));
    }

    for (a, b) in pairs {
        let st_a = state.vms[&a].lifecycle;
        let st_b = state.vms[&b].lifecycle;
        let target = TargetSchema::Existing(vec![a, b]);

        // Start pair
        let newly_running = usize::from(st_a != LifecycleState::Running)
            + usize::from(st_b != LifecycleState::Running);
        if running_count + newly_running <= config.max_running_instances {
            let class = if newly_running > 0 {
                ScenarioClass::Valid
            } else {
                ScenarioClass::Idempotent
            };
            if should_include_class(class, config) {
                schemas.push(ActionSchema::Start {
                    class,
                    targets: target.clone(),
                });
            }
        }

        // Graceful stop pair
        let graceful_class =
            if st_a == LifecycleState::Suspended || st_b == LifecycleState::Suspended {
                ScenarioClass::Negative
            } else if st_a == LifecycleState::Running || st_b == LifecycleState::Running {
                ScenarioClass::Valid
            } else {
                ScenarioClass::Idempotent
            };
        if should_include_class(graceful_class, config) {
            schemas.push(ActionSchema::Stop {
                class: graceful_class,
                targets: target.clone(),
                force: false,
            });
        }

        // Force stop pair
        let force_class = if st_a != LifecycleState::Stopped || st_b != LifecycleState::Stopped {
            ScenarioClass::Valid
        } else {
            ScenarioClass::Idempotent
        };
        if should_include_class(force_class, config) {
            schemas.push(ActionSchema::Stop {
                class: force_class,
                targets: target.clone(),
                force: true,
            });
        }

        // Suspend pair
        if config.supports_suspend {
            let susp_class = if st_a == LifecycleState::Running || st_b == LifecycleState::Running {
                ScenarioClass::Valid
            } else {
                ScenarioClass::Idempotent
            };
            if should_include_class(susp_class, config) {
                schemas.push(ActionSchema::Suspend {
                    class: susp_class,
                    targets: target.clone(),
                });
            }
        }

        // Restart pair
        if running_count + newly_running <= config.max_running_instances {
            schemas.push(ActionSchema::Restart {
                class: ScenarioClass::Valid,
                targets: target.clone(),
                running_only: false,
            });
        }
        let ro_class = if newly_running == 0 {
            ScenarioClass::Valid
        } else {
            ScenarioClass::Negative
        };
        if should_include_class(ro_class, config) {
            schemas.push(ActionSchema::Restart {
                class: ro_class,
                targets: target.clone(),
                running_only: true,
            });
        }

        // Delete pair
        schemas.push(ActionSchema::DeleteInstances {
            class: ScenarioClass::Valid,
            targets: target,
            force: true,
        });
    }

    let any_running = state
        .vms
        .values()
        .any(|v| v.lifecycle == LifecycleState::Running);
    let any_suspended = state
        .vms
        .values()
        .any(|v| v.lifecycle == LifecycleState::Suspended);
    let any_stopped = state
        .vms
        .values()
        .any(|v| v.lifecycle == LifecycleState::Stopped);

    // start --all
    if state.vms.len() <= config.max_running_instances {
        let class = if any_stopped || any_suspended {
            ScenarioClass::Valid
        } else {
            ScenarioClass::Idempotent
        };
        if should_include_class(class, config) {
            schemas.push(ActionSchema::Start {
                class,
                targets: TargetSchema::All,
            });
        }
    }

    // stop --all (excluded when both Running and Suspended coexist due to C++ unordered_map iteration)
    if !(any_running && any_suspended) {
        let class = if any_suspended {
            ScenarioClass::Negative
        } else if any_running {
            ScenarioClass::Valid
        } else {
            ScenarioClass::Idempotent
        };
        if should_include_class(class, config) {
            schemas.push(ActionSchema::Stop {
                class,
                targets: TargetSchema::All,
                force: false,
            });
        }
    }

    // stop --force --all
    let force_all_class = if any_running || any_suspended {
        ScenarioClass::Valid
    } else {
        ScenarioClass::Idempotent
    };
    if should_include_class(force_all_class, config) {
        schemas.push(ActionSchema::Stop {
            class: force_all_class,
            targets: TargetSchema::All,
            force: true,
        });
    }

    // suspend --all
    if config.supports_suspend {
        let susp_all_class = if any_running {
            ScenarioClass::Valid
        } else {
            ScenarioClass::Idempotent
        };
        if should_include_class(susp_all_class, config) {
            schemas.push(ActionSchema::Suspend {
                class: susp_all_class,
                targets: TargetSchema::All,
            });
        }
    }

    // restart --all & restart --running-only --all
    if state.vms.len() <= config.max_running_instances {
        let restart_all_class = if state.vms.is_empty() {
            ScenarioClass::Idempotent
        } else {
            ScenarioClass::Valid
        };
        if should_include_class(restart_all_class, config) {
            schemas.push(ActionSchema::Restart {
                class: restart_all_class,
                targets: TargetSchema::All,
                running_only: false,
            });
        }
    }
    let restart_ro_all_class = if state.vms.is_empty() {
        ScenarioClass::Idempotent
    } else if any_stopped || any_suspended {
        ScenarioClass::Negative
    } else {
        ScenarioClass::Valid
    };
    if should_include_class(restart_ro_all_class, config) {
        schemas.push(ActionSchema::Restart {
            class: restart_ro_all_class,
            targets: TargetSchema::All,
            running_only: true,
        });
    }

    // delete --force --all
    let del_all_class = if state.vms.is_empty() {
        ScenarioClass::Idempotent
    } else {
        ScenarioClass::Valid
    };
    if should_include_class(del_all_class, config) {
        schemas.push(ActionSchema::DeleteInstances {
            class: del_all_class,
            targets: TargetSchema::All,
            force: true,
        });
    }
}

fn emit_missing_target_schemas(
    state: &MultipassState,
    config: &ModelConfig,
    existing_names: &[String],
    schemas: &mut Vec<ActionSchema>,
) {
    let mut missing_targets = vec![TargetSchema::FreshMissing];
    if let Some(deleted) = state.deleted_vms.iter().next_back() {
        missing_targets.push(TargetSchema::Deleted(deleted.clone()));
    }
    if config.enable_multi_target
        && let Some(first_existing) = existing_names.first()
    {
        missing_targets.push(TargetSchema::MixedExistingAndFreshMissing(
            first_existing.clone(),
        ));
    }

    for target in missing_targets {
        schemas.push(ActionSchema::Start {
            class: ScenarioClass::Negative,
            targets: target.clone(),
        });
        schemas.push(ActionSchema::Stop {
            class: ScenarioClass::Negative,
            targets: target.clone(),
            force: false,
        });
        schemas.push(ActionSchema::Stop {
            class: ScenarioClass::Negative,
            targets: target.clone(),
            force: true,
        });
        if config.supports_suspend {
            schemas.push(ActionSchema::Suspend {
                class: ScenarioClass::Negative,
                targets: target.clone(),
            });
        }
        schemas.push(ActionSchema::Restart {
            class: ScenarioClass::Negative,
            targets: target.clone(),
            running_only: false,
        });
        schemas.push(ActionSchema::Restart {
            class: ScenarioClass::Negative,
            targets: target.clone(),
            running_only: true,
        });
        schemas.push(ActionSchema::DeleteInstances {
            class: ScenarioClass::Negative,
            targets: target,
            force: true,
        });
    }
}

fn restore_class_for_stopped_vm(vm_state: &VmState, snap_name: &str) -> ScenarioClass {
    let snap = &vm_state.snapshots[snap_name];
    if vm_state.head_snapshot.as_deref() != Some(snap_name)
        || vm_state.dirty_since_snapshot
        || vm_state.spec != snap.spec
    {
        ScenarioClass::Valid
    } else {
        ScenarioClass::Idempotent
    }
}

fn emit_snapshot_and_restore_schemas(
    state: &MultipassState,
    config: &ModelConfig,
    running_count: usize,
    schemas: &mut Vec<ActionSchema>,
) {
    for (vm_name, vm_state) in &state.vms {
        let vm_target = SingleVmTargetSchema::Existing(vm_name.clone());
        let under_cap = vm_state.snapshots.len() < config.max_snapshots_per_vm;

        match vm_state.lifecycle {
            LifecycleState::Stopped => {
                if under_cap {
                    for naming in [
                        SnapshotNamingSchema::Auto,
                        SnapshotNamingSchema::FreshCustom,
                    ] {
                        schemas.push(ActionSchema::Snapshot {
                            class: ScenarioClass::Valid,
                            vm: vm_target.clone(),
                            naming: naming.clone(),
                            with_comment: matches!(naming, SnapshotNamingSchema::FreshCustom),
                            restart: false,
                        });
                        if running_count < config.max_running_instances {
                            schemas.push(ActionSchema::Snapshot {
                                class: ScenarioClass::Valid,
                                vm: vm_target.clone(),
                                naming,
                                with_comment: false,
                                restart: true,
                            });
                        }
                    }
                }

                // Valid DeleteSnapshot & Valid/Idempotent Restore (on Stopped instances)
                for snap_name in vm_state.snapshots.keys() {
                    schemas.push(ActionSchema::DeleteSnapshot {
                        class: ScenarioClass::Valid,
                        vm: vm_target.clone(),
                        snapshot: SnapshotTargetSchema::Existing(snap_name.clone()),
                        force: true,
                    });

                    let restore_class = restore_class_for_stopped_vm(vm_state, snap_name);
                    if should_include_class(restore_class, config) {
                        schemas.push(ActionSchema::Restore {
                            class: restore_class,
                            vm: vm_target.clone(),
                            snapshot: SnapshotTargetSchema::Existing(snap_name.clone()),
                            destructive: true,
                        });
                    }
                }

                if config.include_negative {
                    schemas.push(ActionSchema::DeleteSnapshot {
                        class: ScenarioClass::Negative,
                        vm: vm_target.clone(),
                        snapshot: SnapshotTargetSchema::FreshMissing,
                        force: true,
                    });
                    schemas.push(ActionSchema::Restore {
                        class: ScenarioClass::Negative,
                        vm: vm_target.clone(),
                        snapshot: SnapshotTargetSchema::FreshMissing,
                        destructive: true,
                    });
                    if let Some(existing_snap) = vm_state.snapshots.keys().next() {
                        schemas.push(ActionSchema::DeleteSnapshot {
                            class: ScenarioClass::Negative,
                            vm: vm_target.clone(),
                            snapshot: SnapshotTargetSchema::Existing(existing_snap.clone()),
                            force: false,
                        });
                        schemas.push(ActionSchema::Restore {
                            class: ScenarioClass::Negative,
                            vm: vm_target.clone(),
                            snapshot: SnapshotTargetSchema::Existing(existing_snap.clone()),
                            destructive: false,
                        });
                        schemas.push(ActionSchema::Snapshot {
                            class: ScenarioClass::Negative,
                            vm: vm_target.clone(),
                            naming: SnapshotNamingSchema::Duplicate(existing_snap.clone()),
                            with_comment: false,
                            restart: false,
                        });
                        if running_count < config.max_running_instances {
                            schemas.push(ActionSchema::Snapshot {
                                class: ScenarioClass::Negative,
                                vm: vm_target,
                                naming: SnapshotNamingSchema::Duplicate(existing_snap.clone()),
                                with_comment: false,
                                restart: true,
                            });
                        }
                    }
                }
            }
            LifecycleState::Running => {
                if under_cap {
                    schemas.push(ActionSchema::Snapshot {
                        class: ScenarioClass::Valid,
                        vm: vm_target.clone(),
                        naming: SnapshotNamingSchema::Auto,
                        with_comment: true,
                        restart: true,
                    });
                }
                if config.include_negative {
                    schemas.push(ActionSchema::Snapshot {
                        class: ScenarioClass::Negative,
                        vm: vm_target.clone(),
                        naming: SnapshotNamingSchema::Auto,
                        with_comment: false,
                        restart: false,
                    });
                    if let Some(existing_snap) = vm_state.snapshots.keys().next() {
                        schemas.push(ActionSchema::Restore {
                            class: ScenarioClass::Negative,
                            vm: vm_target.clone(),
                            snapshot: SnapshotTargetSchema::Existing(existing_snap.clone()),
                            destructive: true,
                        });
                        schemas.push(ActionSchema::Snapshot {
                            class: ScenarioClass::Negative,
                            vm: vm_target,
                            naming: SnapshotNamingSchema::Duplicate(existing_snap.clone()),
                            with_comment: false,
                            restart: true,
                        });
                    }
                }
            }
            LifecycleState::Suspended => {
                if under_cap && running_count < config.max_running_instances {
                    schemas.push(ActionSchema::Snapshot {
                        class: ScenarioClass::Valid,
                        vm: vm_target.clone(),
                        naming: SnapshotNamingSchema::Auto,
                        with_comment: false,
                        restart: true,
                    });
                }
                if config.include_negative {
                    schemas.push(ActionSchema::Snapshot {
                        class: ScenarioClass::Negative,
                        vm: vm_target.clone(),
                        naming: SnapshotNamingSchema::Auto,
                        with_comment: false,
                        restart: false,
                    });
                    if let Some(existing_snap) = vm_state.snapshots.keys().next() {
                        schemas.push(ActionSchema::Restore {
                            class: ScenarioClass::Negative,
                            vm: vm_target.clone(),
                            snapshot: SnapshotTargetSchema::Existing(existing_snap.clone()),
                            destructive: true,
                        });
                        if running_count < config.max_running_instances {
                            schemas.push(ActionSchema::Snapshot {
                                class: ScenarioClass::Negative,
                                vm: vm_target,
                                naming: SnapshotNamingSchema::Duplicate(existing_snap.clone()),
                                with_comment: false,
                                restart: true,
                            });
                        }
                    }
                }
            }
        }
    }

    if config.include_negative {
        let mut missing_vms = vec![SingleVmTargetSchema::FreshMissing];
        if let Some(deleted) = state.deleted_vms.iter().next_back() {
            missing_vms.push(SingleVmTargetSchema::Deleted(deleted.clone()));
        }
        for missing_vm in missing_vms {
            schemas.push(ActionSchema::Snapshot {
                class: ScenarioClass::Negative,
                vm: missing_vm.clone(),
                naming: SnapshotNamingSchema::Auto,
                with_comment: false,
                restart: false,
            });
            schemas.push(ActionSchema::DeleteSnapshot {
                class: ScenarioClass::Negative,
                vm: missing_vm.clone(),
                snapshot: SnapshotTargetSchema::FreshMissing,
                force: true,
            });
            schemas.push(ActionSchema::Restore {
                class: ScenarioClass::Negative,
                vm: missing_vm,
                snapshot: SnapshotTargetSchema::FreshMissing,
                destructive: true,
            });
        }
    }
}

fn should_include_class(class: ScenarioClass, config: &ModelConfig) -> bool {
    match class {
        ScenarioClass::Valid => true,
        ScenarioClass::Idempotent => config.include_idempotent,
        ScenarioClass::Negative => config.include_negative,
    }
}
