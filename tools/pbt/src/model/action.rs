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

use crate::model::predict::ExpectedOutcome;
use crate::model::state::{ModelConfig, ResourceSpec};
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CommandFamily {
    Launch,
    Clone,
    Start,
    Stop,
    Suspend,
    Restart,
    Snapshot,
    Restore,
    DeleteInstance,
    DeleteSnapshot,
}

impl fmt::Display for CommandFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Launch => "launch",
            Self::Clone => "clone",
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Suspend => "suspend",
            Self::Restart => "restart",
            Self::Snapshot => "snapshot",
            Self::Restore => "restore",
            Self::DeleteInstance => "delete-instance",
            Self::DeleteSnapshot => "delete-snapshot",
        };
        f.write_str(label)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ScenarioClass {
    Valid,
    Idempotent,
    Negative,
}

impl fmt::Display for ScenarioClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Valid => "Valid",
            Self::Idempotent => "Idempotent",
            Self::Negative => "Negative",
        };
        f.write_str(label)
    }
}

/// Concrete target selector used in multi-instance `MultipassAction` commands.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TargetSelector {
    Names(Vec<String>),
    All,
}

impl TargetSelector {
    pub fn without_vm(&self, target_vm: &str) -> Option<Self> {
        match self {
            Self::All => Some(Self::All),
            Self::Names(names) => {
                let filtered: Vec<String> = names
                    .iter()
                    .filter(|n| n.as_str() != target_vm)
                    .cloned()
                    .collect();
                (!filtered.is_empty()).then_some(Self::Names(filtered))
            }
        }
    }

    pub fn map_vms(&self, map_vm: &mut impl FnMut(&str) -> String) -> Self {
        match self {
            Self::All => Self::All,
            Self::Names(names) => Self::Names(names.iter().map(|n| map_vm(n)).collect()),
        }
    }
}

impl fmt::Display for TargetSelector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Names(names) => f.write_str(&names.join(" ")),
            Self::All => f.write_str("--all"),
        }
    }
}

/// Borrowed view of how a `MultipassAction` addresses instance target(s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionTargetRef<'a> {
    Selector(&'a TargetSelector),
    SingleVm(&'a str),
}

/// Concrete, fully-instantiated Multipass CLI action ready for `predict` or CLI execution.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MultipassAction {
    Launch {
        vm: String,
        spec: ResourceSpec,
    },
    Clone {
        source: String,
        name: Option<String>,
    },
    Start {
        targets: TargetSelector,
    },
    Stop {
        targets: TargetSelector,
        force: bool,
    },
    Suspend {
        targets: TargetSelector,
    },
    Restart {
        targets: TargetSelector,
        running_only: bool,
    },
    DeleteInstances {
        targets: TargetSelector,
        force: bool,
    },
    DeleteSnapshot {
        vm: String,
        snapshot: String,
        force: bool,
    },
    Snapshot {
        vm: String,
        name: Option<String>,
        comment: Option<String>,
        restart: bool,
    },
    Restore {
        vm: String,
        snapshot: String,
        destructive: bool,
    },
}

impl MultipassAction {
    pub fn family(&self) -> CommandFamily {
        match self {
            Self::Launch { .. } => CommandFamily::Launch,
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

    pub fn target_ref(&self) -> ActionTargetRef<'_> {
        match self {
            Self::Launch { vm, .. }
            | Self::DeleteSnapshot { vm, .. }
            | Self::Snapshot { vm, .. }
            | Self::Restore { vm, .. } => ActionTargetRef::SingleVm(vm.as_str()),
            Self::Clone { source, .. } => ActionTargetRef::SingleVm(source.as_str()),
            Self::Start { targets }
            | Self::Stop { targets, .. }
            | Self::Suspend { targets }
            | Self::Restart { targets, .. }
            | Self::DeleteInstances { targets, .. } => ActionTargetRef::Selector(targets),
        }
    }

    /// Returns `true` if this action addresses `vm_name` (either directly, as a clone destination,
    /// in `Names`, or via `--all`).
    pub fn targets_vm(&self, vm_name: &str) -> bool {
        if let Self::Clone { source, name } = self {
            return source == vm_name || name.as_deref() == Some(vm_name);
        }
        match self.target_ref() {
            ActionTargetRef::SingleVm(vm) => vm == vm_name,
            ActionTargetRef::Selector(TargetSelector::All) => true,
            ActionTargetRef::Selector(TargetSelector::Names(names)) => {
                names.iter().any(|n| n == vm_name)
            }
        }
    }

    pub fn target_selector(&self) -> Option<&TargetSelector> {
        match self.target_ref() {
            ActionTargetRef::Selector(targets) => Some(targets),
            ActionTargetRef::SingleVm(_) => None,
        }
    }

    pub fn with_target_selector(&self, new_targets: TargetSelector) -> Option<Self> {
        match self {
            Self::Start { .. } => Some(Self::Start {
                targets: new_targets,
            }),
            Self::Stop { force, .. } => Some(Self::Stop {
                targets: new_targets,
                force: *force,
            }),
            Self::Suspend { .. } => Some(Self::Suspend {
                targets: new_targets,
            }),
            Self::Restart { running_only, .. } => Some(Self::Restart {
                targets: new_targets,
                running_only: *running_only,
            }),
            Self::DeleteInstances { force, .. } => Some(Self::DeleteInstances {
                targets: new_targets,
                force: *force,
            }),
            Self::Launch { .. }
            | Self::Clone { .. }
            | Self::DeleteSnapshot { .. }
            | Self::Snapshot { .. }
            | Self::Restore { .. } => None,
        }
    }

    /// Drops `target_vm` from this action; returns `None` when the action targeted `target_vm` exclusively.
    pub fn without_vm(&self, target_vm: &str) -> Option<Self> {
        match self {
            Self::Launch { vm, .. }
            | Self::DeleteSnapshot { vm, .. }
            | Self::Snapshot { vm, .. }
            | Self::Restore { vm, .. } => (vm != target_vm).then(|| self.clone()),
            Self::Clone { source, name } => {
                (source != target_vm && name.as_deref() != Some(target_vm)).then(|| self.clone())
            }
            Self::Start { targets } => {
                targets
                    .without_vm(target_vm)
                    .map(|new_targets| Self::Start {
                        targets: new_targets,
                    })
            }
            Self::Stop { targets, force } => {
                targets.without_vm(target_vm).map(|new_targets| Self::Stop {
                    targets: new_targets,
                    force: *force,
                })
            }
            Self::Suspend { targets } => {
                targets
                    .without_vm(target_vm)
                    .map(|new_targets| Self::Suspend {
                        targets: new_targets,
                    })
            }
            Self::Restart {
                targets,
                running_only,
            } => targets
                .without_vm(target_vm)
                .map(|new_targets| Self::Restart {
                    targets: new_targets,
                    running_only: *running_only,
                }),
            Self::DeleteInstances { targets, force } => {
                targets
                    .without_vm(target_vm)
                    .map(|new_targets| Self::DeleteInstances {
                        targets: new_targets,
                        force: *force,
                    })
            }
        }
    }

    /// Visits all VM and explicit snapshot identifiers referenced by this action in left-to-right order.
    pub fn visit_identifiers(&self, on_vm: &mut impl FnMut(&str), on_snap: &mut impl FnMut(&str)) {
        match self {
            Self::Launch { vm, .. } => on_vm(vm),
            Self::Clone { source, name } => {
                on_vm(source);
                if let Some(dest) = name {
                    on_vm(dest);
                }
            }
            Self::Start { targets }
            | Self::Stop { targets, .. }
            | Self::Suspend { targets }
            | Self::Restart { targets, .. }
            | Self::DeleteInstances { targets, .. } => {
                if let TargetSelector::Names(names) = targets {
                    for name in names {
                        on_vm(name);
                    }
                }
            }
            Self::DeleteSnapshot { vm, snapshot, .. } | Self::Restore { vm, snapshot, .. } => {
                on_vm(vm);
                on_snap(snapshot);
            }
            Self::Snapshot { vm, name, .. } => {
                on_vm(vm);
                if let Some(explicit) = name {
                    on_snap(explicit);
                }
            }
        }
    }

    /// Rewrites VM and explicit snapshot identifiers using `map_vm` and `map_snap`.
    pub fn map_identifiers(
        &self,
        map_vm: &mut impl FnMut(&str) -> String,
        map_snap: &mut impl FnMut(&str) -> String,
    ) -> Self {
        match self {
            Self::Launch { vm, spec } => Self::Launch {
                vm: map_vm(vm),
                spec: spec.clone(),
            },
            Self::Clone { source, name } => Self::Clone {
                source: map_vm(source),
                name: name.as_deref().map(&mut *map_vm),
            },
            Self::Start { targets } => Self::Start {
                targets: targets.map_vms(map_vm),
            },
            Self::Stop { targets, force } => Self::Stop {
                targets: targets.map_vms(map_vm),
                force: *force,
            },
            Self::Suspend { targets } => Self::Suspend {
                targets: targets.map_vms(map_vm),
            },
            Self::Restart {
                targets,
                running_only,
            } => Self::Restart {
                targets: targets.map_vms(map_vm),
                running_only: *running_only,
            },
            Self::DeleteInstances { targets, force } => Self::DeleteInstances {
                targets: targets.map_vms(map_vm),
                force: *force,
            },
            Self::DeleteSnapshot {
                vm,
                snapshot,
                force,
            } => Self::DeleteSnapshot {
                vm: map_vm(vm),
                snapshot: map_snap(snapshot),
                force: *force,
            },
            Self::Snapshot {
                vm,
                name,
                comment,
                restart,
            } => Self::Snapshot {
                vm: map_vm(vm),
                name: name.as_deref().map(map_snap),
                comment: comment.clone(),
                restart: *restart,
            },
            Self::Restore {
                vm,
                snapshot,
                destructive,
            } => Self::Restore {
                vm: map_vm(vm),
                snapshot: map_snap(snapshot),
                destructive: *destructive,
            },
        }
    }

    /// Returns a copy with minimal valid hardware resources if this step configures non-minimal resources.
    pub fn with_minimal_resources(
        &self,
        expected_outcome: ExpectedOutcome,
        config: &ModelConfig,
    ) -> Option<Self> {
        match self {
            Self::Launch { vm, spec } => {
                let min_spec = config.min_valid_spec();
                (expected_outcome == ExpectedOutcome::Success && *spec != min_spec).then(|| {
                    Self::Launch {
                        vm: vm.clone(),
                        spec: min_spec,
                    }
                })
            }
            Self::Clone { .. }
            | Self::Start { .. }
            | Self::Stop { .. }
            | Self::Suspend { .. }
            | Self::Restart { .. }
            | Self::DeleteInstances { .. }
            | Self::DeleteSnapshot { .. }
            | Self::Snapshot { .. }
            | Self::Restore { .. } => None,
        }
    }

    /// Returns a copy with optional non-behavioral metadata (such as comments) stripped.
    pub fn without_optional_metadata(&self) -> Option<Self> {
        match self {
            Self::Snapshot {
                vm,
                name,
                comment: Some(_),
                restart,
            } => Some(Self::Snapshot {
                vm: vm.clone(),
                name: name.clone(),
                comment: None,
                restart: *restart,
            }),
            Self::Launch { .. }
            | Self::Clone { .. }
            | Self::Start { .. }
            | Self::Stop { .. }
            | Self::Suspend { .. }
            | Self::Restart { .. }
            | Self::DeleteInstances { .. }
            | Self::DeleteSnapshot { .. }
            | Self::Snapshot { comment: None, .. }
            | Self::Restore { .. } => None,
        }
    }

    /// Proposes dropping an optional boolean modifier (`--force`, `--running-only`, `--destructive`)
    /// for Pass-5 canonicalization; callers accept it only if `predict` preserves `(outcome, next_state)`.
    pub fn without_redundant_flags(&self) -> Option<Self> {
        match self {
            Self::Stop {
                targets,
                force: true,
            } => Some(Self::Stop {
                targets: targets.clone(),
                force: false,
            }),
            Self::Restart {
                targets,
                running_only: true,
            } => Some(Self::Restart {
                targets: targets.clone(),
                running_only: false,
            }),
            Self::Restore {
                vm,
                snapshot,
                destructive: true,
            } => Some(Self::Restore {
                vm: vm.clone(),
                snapshot: snapshot.clone(),
                destructive: false,
            }),
            Self::Launch { .. }
            | Self::Clone { .. }
            | Self::Start { .. }
            | Self::Stop { force: false, .. }
            | Self::Suspend { .. }
            | Self::Restart {
                running_only: false,
                ..
            }
            | Self::DeleteInstances { .. }
            | Self::DeleteSnapshot { .. }
            | Self::Snapshot { .. }
            | Self::Restore {
                destructive: false, ..
            } => None,
        }
    }

    /// Builds the exact `multipass` CLI argument vector (excluding the `multipass` binary name).
    pub fn to_cli_args(&self, pinned_image: &str) -> Vec<String> {
        match self {
            Self::Launch { vm, spec } => {
                let mut args = vec![
                    "launch".to_string(),
                    "--name".to_string(),
                    vm.clone(),
                    "--cpus".to_string(),
                    spec.cpus.to_string(),
                    "--memory".to_string(),
                    format!("{}M", spec.memory_mib),
                    "--disk".to_string(),
                    format!("{}M", spec.disk_mib),
                ];
                if !pinned_image.is_empty() {
                    args.push(pinned_image.to_string());
                }
                args
            }
            Self::Clone { source, name } => {
                let mut args = vec!["clone".to_string(), source.clone()];
                if let Some(dest) = name {
                    args.push("--name".to_string());
                    args.push(dest.clone());
                }
                args
            }
            Self::Start { targets } => {
                let mut args = vec!["start".to_string()];
                append_targets(&mut args, targets);
                args
            }
            Self::Stop { targets, force } => {
                let mut args = vec!["stop".to_string()];
                if *force {
                    args.push("--force".to_string());
                }
                append_targets(&mut args, targets);
                args
            }
            Self::Suspend { targets } => {
                let mut args = vec!["suspend".to_string()];
                append_targets(&mut args, targets);
                args
            }
            Self::Restart {
                targets,
                running_only,
            } => {
                let mut args = vec!["restart".to_string()];
                if *running_only {
                    args.push("--running-only".to_string());
                }
                append_targets(&mut args, targets);
                args
            }
            Self::DeleteInstances { targets, force } => {
                let mut args = vec!["delete".to_string()];
                if *force {
                    args.push("--force".to_string());
                }
                append_targets(&mut args, targets);
                args
            }
            Self::DeleteSnapshot {
                vm,
                snapshot,
                force,
            } => {
                let mut args = vec!["delete".to_string()];
                if *force {
                    args.push("--force".to_string());
                }
                args.push(format!("{vm}.{snapshot}"));
                args
            }
            Self::Snapshot {
                vm,
                name,
                comment,
                restart,
            } => {
                let mut args = vec!["snapshot".to_string()];
                if *restart {
                    args.push("--restart".to_string());
                }
                if let Some(snap_name) = name {
                    args.push("--name".to_string());
                    args.push(snap_name.clone());
                }
                if let Some(note) = comment {
                    args.push("--comment".to_string());
                    args.push(note.clone());
                }
                args.push(vm.clone());
                args
            }
            Self::Restore {
                vm,
                snapshot,
                destructive,
            } => {
                let mut args = vec!["restore".to_string()];
                if *destructive {
                    args.push("--destructive".to_string());
                }
                args.push(format!("{vm}.{snapshot}"));
                args
            }
        }
    }

    /// Parses either JSON or a concise CLI-like shorthand string.
    pub fn parse_flexible(input: &str, default_spec: &ResourceSpec) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.starts_with('{') {
            return serde_json::from_str(trimmed)
                .map_err(|err| format!("invalid MultipassAction JSON: {err}"));
        }

        let tokens = tokenize_shorthand(trimmed)?;
        let tokens = if tokens.first().map(String::as_str) == Some("multipass") {
            &tokens[1..]
        } else {
            &tokens[..]
        };

        let Some((cmd, rest)) = tokens.split_first() else {
            return Err("empty action string".to_string());
        };

        match cmd.as_str() {
            "launch" => parse_launch_shorthand(rest, default_spec),
            "clone" => parse_clone_shorthand(rest),
            "start" => Ok(Self::Start {
                targets: parse_targets_shorthand(rest)?,
            }),
            "stop" => {
                let mut force = false;
                let mut filtered = Vec::new();
                for tok in rest {
                    if tok == "--force" || tok == "-f" {
                        force = true;
                    } else {
                        filtered.push(tok.clone());
                    }
                }
                Ok(Self::Stop {
                    targets: parse_targets_shorthand(&filtered)?,
                    force,
                })
            }
            "suspend" => Ok(Self::Suspend {
                targets: parse_targets_shorthand(rest)?,
            }),
            "restart" => {
                let mut running_only = false;
                let mut filtered = Vec::new();
                for tok in rest {
                    if tok == "--running-only" {
                        running_only = true;
                    } else {
                        filtered.push(tok.clone());
                    }
                }
                Ok(Self::Restart {
                    targets: parse_targets_shorthand(&filtered)?,
                    running_only,
                })
            }
            "delete" | "rm" => parse_delete_shorthand(rest),
            "snapshot" => parse_snapshot_shorthand(rest),
            "restore" => parse_restore_shorthand(rest),
            other => Err(format!("unsupported command '{other}'")),
        }
    }
}

fn append_targets(args: &mut Vec<String>, targets: &TargetSelector) {
    match targets {
        TargetSelector::Names(names) => args.extend(names.iter().cloned()),
        TargetSelector::All => args.push("--all".to_string()),
    }
}

fn tokenize_shorthand(input: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;

    for ch in input.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if quote.is_some() {
        return Err("unterminated quote in action shorthand".to_string());
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

fn parse_mib_token(raw: &str) -> Result<u64, String> {
    let s = raw.trim();
    if let Some(num) = s.strip_suffix("GiB").or_else(|| s.strip_suffix('G')) {
        let gib: u64 = num
            .parse()
            .map_err(|_| format!("invalid GiB size '{raw}'"))?;
        Ok(gib.saturating_mul(1024))
    } else if let Some(num) = s.strip_suffix("MiB").or_else(|| s.strip_suffix('M')) {
        num.parse().map_err(|_| format!("invalid MiB size '{raw}'"))
    } else {
        s.parse()
            .map_err(|_| format!("invalid MiB integer '{raw}' (use M or G suffix)"))
    }
}

fn parse_launch_shorthand(
    rest: &[String],
    default_spec: &ResourceSpec,
) -> Result<MultipassAction, String> {
    let mut vm_name: Option<String> = None;
    let mut cpus = default_spec.cpus;
    let mut memory_mib = default_spec.memory_mib;
    let mut disk_mib = default_spec.disk_mib;

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--name" | "-n" => {
                i += 1;
                vm_name = Some(rest.get(i).ok_or("--name requires a value")?.clone());
            }
            "--cpus" | "-c" => {
                i += 1;
                cpus = rest
                    .get(i)
                    .ok_or("--cpus requires a value")?
                    .parse()
                    .map_err(|_| "invalid --cpus integer".to_string())?;
            }
            "--memory" | "-m" => {
                i += 1;
                memory_mib = parse_mib_token(rest.get(i).ok_or("--memory requires a value")?)?;
            }
            "--disk" | "-d" => {
                i += 1;
                disk_mib = parse_mib_token(rest.get(i).ok_or("--disk requires a value")?)?;
            }
            tok if tok.starts_with('-') => {
                return Err(format!("unsupported launch flag '{tok}'"));
            }
            tok => {
                if vm_name.is_none() {
                    vm_name = Some(tok.to_string());
                }
            }
        }
        i += 1;
    }

    let vm = vm_name.ok_or("launch requires an instance name (e.g. `launch --name vm1`)")?;
    Ok(MultipassAction::Launch {
        vm,
        spec: ResourceSpec {
            cpus,
            memory_mib,
            disk_mib,
        },
    })
}

fn parse_targets_shorthand(rest: &[String]) -> Result<TargetSelector, String> {
    let mut all = false;
    let mut names = Vec::new();
    for tok in rest {
        if tok == "--all" {
            all = true;
        } else if tok.starts_with('-') {
            return Err(format!("unexpected option '{tok}'"));
        } else {
            names.push(tok.clone());
        }
    }
    if all && !names.is_empty() {
        return Err("cannot combine `--all` with explicit instance names".to_string());
    }
    if all {
        Ok(TargetSelector::All)
    } else if !names.is_empty() {
        Ok(TargetSelector::Names(names))
    } else {
        Err("expected at least one instance name or `--all`".to_string())
    }
}

fn parse_delete_shorthand(rest: &[String]) -> Result<MultipassAction, String> {
    let mut force = false;
    let mut all = false;
    let mut items = Vec::new();

    for tok in rest {
        match tok.as_str() {
            "--force" | "-f" => force = true,
            "--all" => all = true,
            other if other.starts_with('-') => {
                return Err(format!("unsupported delete option '{other}'"));
            }
            other => items.push(other.to_string()),
        }
    }

    if all && !items.is_empty() {
        return Err("cannot combine `--all` with explicit targets".to_string());
    }
    if all {
        return Ok(MultipassAction::DeleteInstances {
            targets: TargetSelector::All,
            force,
        });
    }
    if items.len() == 1
        && let Some((vm, snap)) = items[0].split_once('.')
    {
        if vm.is_empty() || snap.is_empty() || snap.contains('.') {
            return Err(format!("invalid snapshot target '{}'", items[0]));
        }
        return Ok(MultipassAction::DeleteSnapshot {
            vm: vm.to_string(),
            snapshot: snap.to_string(),
            force,
        });
    }
    if items.is_empty() {
        return Err("delete requires at least one target or `--all`".to_string());
    }
    if items.iter().any(|t| t.contains('.')) {
        return Err("DeleteSnapshot supports a single `<vm>.<snapshot>` target".to_string());
    }
    Ok(MultipassAction::DeleteInstances {
        targets: TargetSelector::Names(items),
        force,
    })
}

fn parse_snapshot_shorthand(rest: &[String]) -> Result<MultipassAction, String> {
    let mut vm: Option<String> = None;
    let mut name: Option<String> = None;
    let mut comment: Option<String> = None;
    let mut restart = false;

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--restart" | "-r" => restart = true,
            "--name" | "-n" => {
                i += 1;
                name = Some(rest.get(i).ok_or("--name requires a value")?.clone());
            }
            "--comment" | "-c" | "-m" => {
                i += 1;
                comment = Some(rest.get(i).ok_or("--comment requires a value")?.clone());
            }
            tok if tok.starts_with('-') => {
                return Err(format!("unsupported snapshot option '{tok}'"));
            }
            tok => {
                if vm.is_some() {
                    return Err("snapshot accepts only one instance name".to_string());
                }
                vm = Some(tok.to_string());
            }
        }
        i += 1;
    }

    Ok(MultipassAction::Snapshot {
        vm: vm.ok_or("snapshot requires an instance name")?,
        name,
        comment,
        restart,
    })
}

fn parse_restore_shorthand(rest: &[String]) -> Result<MultipassAction, String> {
    let mut destructive = false;
    let mut items = Vec::new();

    for tok in rest {
        match tok.as_str() {
            "--destructive" | "-d" => destructive = true,
            other if other.starts_with('-') => {
                return Err(format!("unsupported restore option '{other}'"));
            }
            other => items.push(other.to_string()),
        }
    }

    if items.len() != 1 {
        return Err("restore requires exactly one `<vm>.<snapshot>` target".to_string());
    }
    let Some((vm, snap)) = items[0].split_once('.') else {
        return Err(format!(
            "invalid restore target '{}' (expected `<vm>.<snapshot>`)",
            items[0]
        ));
    };
    if vm.is_empty() || snap.is_empty() || snap.contains('.') {
        return Err(format!(
            "invalid restore target '{}' (expected `<vm>.<snapshot>`)",
            items[0]
        ));
    }

    Ok(MultipassAction::Restore {
        vm: vm.to_string(),
        snapshot: snap.to_string(),
        destructive,
    })
}

fn parse_clone_shorthand(tokens: &[String]) -> Result<MultipassAction, String> {
    let mut name: Option<String> = None;
    let mut positional = Vec::new();
    let mut i = 0;

    while i < tokens.len() {
        match tokens[i].as_str() {
            "--name" | "-n" => {
                let val = tokens
                    .get(i + 1)
                    .ok_or_else(|| "missing value for `--name`".to_string())?;
                name = Some(val.clone());
                i += 2;
            }
            other if other.starts_with("--name=") => {
                name = Some(other["--name=".len()..].to_string());
                i += 1;
            }
            other if other.starts_with('-') => {
                return Err(format!("unsupported clone flag '{other}'"));
            }
            other => {
                positional.push(other.to_string());
                i += 1;
            }
        }
    }

    if positional.len() != 1 {
        return Err("clone requires exactly one `<source_name>` positional argument".to_string());
    }

    Ok(MultipassAction::Clone {
        source: positional.remove(0),
        name,
    })
}
