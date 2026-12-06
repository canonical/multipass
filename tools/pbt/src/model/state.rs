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

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use thiserror::Error;

/// Configuration and capability bounds for the Multipass state machine model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelConfig {
    /// Maximum total existing instances (`Running` + `Stopped` + `Suspended`).
    pub max_instances: usize,
    /// Maximum concurrently running instances (`<= max_instances`).
    pub max_running_instances: usize,
    /// Explicit image alias/name passed to `multipass launch`.
    pub pinned_image: String,
    /// Inclusive lower bound on vCPUs for valid launches.
    pub min_cpus: u32,
    /// Inclusive upper bound on vCPUs for valid launches.
    pub max_cpus: u32,
    /// Inclusive lower bound on memory (in MiB) for valid launches.
    pub min_memory_mib: u64,
    /// Inclusive upper bound on memory (in MiB) for valid launches.
    pub max_memory_mib: u64,
    /// Inclusive lower bound on disk (in MiB) for valid launches.
    pub min_disk_mib: u64,
    /// Inclusive upper bound on disk (in MiB) for valid launches.
    pub max_disk_mib: u64,
    /// Step granularity (in MiB) for sampling random memory and disk values.
    /// At `128` MiB, every step maps 1-to-1 to a distinct `human_readable` string.
    pub resource_step_mib: u64,
    /// Maximum active snapshots per VM for valid `snapshot` schemas.
    pub max_snapshots_per_vm: usize,
    /// Enables 2-VM batch actions and `--all` targets.
    pub enable_multi_target: bool,
    /// Backend capability: supports `multipass suspend`.
    pub supports_suspend: bool,
    /// Backend capability: supports `multipass snapshot` / `snapshots`.
    pub supports_snapshots: bool,
    /// Enables valid no-op schemas (e.g. `start` on `Running`, `suspend` on `Stopped`).
    pub include_idempotent: bool,
    /// Enables expected-rejection schemas with typed `RejectionKind`s.
    pub include_negative: bool,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            max_instances: 4,
            max_running_instances: 2,
            pinned_image: "noble".to_string(),
            min_cpus: 1,
            max_cpus: 4,
            min_memory_mib: 768,
            max_memory_mib: 2048,
            min_disk_mib: 5120,
            max_disk_mib: 10240,
            resource_step_mib: 128,
            max_snapshots_per_vm: 3,
            enable_multi_target: true,
            supports_suspend: true,
            supports_snapshots: true,
            include_idempotent: true,
            include_negative: true,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("max_instances must be at least 1")]
    ZeroMaxInstances,
    #[error("max_running_instances must be in 1..=max_instances (got {running} vs {total})")]
    InvalidMaxRunning { running: usize, total: usize },
    #[error("invalid CPU range {min}..={max} (Multipass minimum is 1)")]
    InvalidCpuRange { min: u32, max: u32 },
    #[error(
        "invalid memory MiB range {min}..={max} with step {step} (Multipass minimum is 512 MiB)"
    )]
    InvalidMemoryRange { min: u64, max: u64, step: u64 },
    #[error(
        "invalid disk MiB range {min}..={max} with step {step} (Multipass minimum is 1024 MiB)"
    )]
    InvalidDiskRange { min: u64, max: u64, step: u64 },
    #[error("resource_step_mib must be at least 1")]
    ZeroResourceStep,
}

impl ModelConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.max_instances == 0 {
            return Err(ConfigError::ZeroMaxInstances);
        }
        if self.max_running_instances == 0 || self.max_running_instances > self.max_instances {
            return Err(ConfigError::InvalidMaxRunning {
                running: self.max_running_instances,
                total: self.max_instances,
            });
        }
        if self.min_cpus < 1 || self.min_cpus > self.max_cpus {
            return Err(ConfigError::InvalidCpuRange {
                min: self.min_cpus,
                max: self.max_cpus,
            });
        }
        if self.resource_step_mib == 0 {
            return Err(ConfigError::ZeroResourceStep);
        }
        if self.min_memory_mib < 512
            || self.min_memory_mib > self.max_memory_mib
            || stepped_values(
                self.min_memory_mib,
                self.max_memory_mib,
                self.resource_step_mib,
            )
            .is_none()
        {
            return Err(ConfigError::InvalidMemoryRange {
                min: self.min_memory_mib,
                max: self.max_memory_mib,
                step: self.resource_step_mib,
            });
        }
        if self.min_disk_mib < 1024
            || self.min_disk_mib > self.max_disk_mib
            || stepped_values(self.min_disk_mib, self.max_disk_mib, self.resource_step_mib)
                .is_none()
        {
            return Err(ConfigError::InvalidDiskRange {
                min: self.min_disk_mib,
                max: self.max_disk_mib,
                step: self.resource_step_mib,
            });
        }
        Ok(())
    }

    /// Returns `(first_aligned, count)` of grid points inside `[min, max]` for `resource_step_mib`.
    pub fn memory_grid(&self) -> (u64, u64) {
        stepped_values(
            self.min_memory_mib,
            self.max_memory_mib,
            self.resource_step_mib,
        )
        .unwrap_or((self.min_memory_mib, 1))
    }

    /// Returns `(first_aligned, count)` of grid points inside `[min, max]` for `resource_step_mib`.
    pub fn disk_grid(&self) -> (u64, u64) {
        stepped_values(self.min_disk_mib, self.max_disk_mib, self.resource_step_mib)
            .unwrap_or((self.min_disk_mib, 1))
    }

    /// Canonical minimal valid `ResourceSpec` for this configuration.
    pub fn min_valid_spec(&self) -> ResourceSpec {
        let (mem_start, _) = self.memory_grid();
        let (disk_start, _) = self.disk_grid();
        ResourceSpec {
            cpus: self.min_cpus,
            memory_mib: mem_start,
            disk_mib: disk_start,
        }
    }
}

/// Computes `(first_multiple_in_range, num_steps)` for multiples of `step` within `[min, max]`.
pub fn stepped_values(min: u64, max: u64, step: u64) -> Option<(u64, u64)> {
    if step == 0 || min > max {
        return None;
    }
    let rem = min % step;
    let first = if rem == 0 {
        min
    } else {
        min.checked_add(step - rem)?
    };
    if first > max {
        return None;
    }
    let count = ((max - first) / step) + 1;
    Some((first, count))
}

/// Steady-state VM lifecycle states modeled by `multipass-pbt` (`DelayedShutdown` excluded).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LifecycleState {
    Running,
    Stopped,
    Suspended,
}

impl LifecycleState {
    pub fn as_cli_str(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Stopped => "Stopped",
            Self::Suspended => "Suspended",
        }
    }

    pub fn from_cli_str(value: &str) -> Option<Self> {
        match value.trim() {
            "Running" => Some(Self::Running),
            "Stopped" => Some(Self::Stopped),
            "Suspended" => Some(Self::Suspended),
            _ => None,
        }
    }
}

impl fmt::Display for LifecycleState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_cli_str())
    }
}

/// Configured VM hardware allocation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ResourceSpec {
    pub cpus: u32,
    pub memory_mib: u64,
    pub disk_mib: u64,
}

impl ResourceSpec {
    /// Checks Multipass's hard launch validation minimums (`constants.h` + `daemon.cpp`).
    pub fn is_multipass_valid(&self) -> bool {
        self.cpus >= 1 && self.memory_mib >= 512 && self.disk_mib >= 1024
    }

    pub fn formatted_cpus(&self) -> String {
        self.cpus.to_string()
    }

    pub fn formatted_memory(&self) -> String {
        format_human_readable_mib(self.memory_mib)
    }

    pub fn formatted_disk(&self) -> String {
        format_human_readable_mib(self.disk_mib)
    }
}

/// Replicates `mp::MemorySize::human_readable(precision = 1, trim_zeros = false)`
/// from `src/utils/memory_size.cpp:121-140`, which uses IEEE-754 32-bit `float` division.
pub fn format_human_readable_bytes(bytes: u64) -> String {
    const KIBI: u64 = 1024;
    const MEBI: u64 = KIBI * 1024;
    const GIBI: u64 = MEBI * 1024;

    for (unit, suffix) in [(GIBI, "GiB"), (MEBI, "MiB"), (KIBI, "KiB")] {
        let quotient = (bytes as f32) / (unit as f32);
        if quotient >= 1.0_f32 {
            return format!("{quotient:.1}{suffix}");
        }
    }
    format!("{bytes}B")
}

/// Formats a MiB value using Multipass's exact `MemorySize::human_readable(1, false)` logic.
pub fn format_human_readable_mib(mib: u64) -> String {
    format_human_readable_bytes(mib.saturating_mul(1024 * 1024))
}

/// Snapshot metadata tracked per VM.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SnapshotState {
    pub name: String,
    pub parent: Option<String>,
    pub comment: String,
    pub spec: ResourceSpec,
}

fn default_true() -> bool {
    true
}

/// Per-instance state tracked by the model.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct VmState {
    pub lifecycle: LifecycleState,
    pub spec: ResourceSpec,
    /// Abstract guest boot generation (starts at `1` on launch; increments only on cold boot/reboot).
    pub boot_era: u64,
    /// Active snapshots keyed by snapshot name.
    pub snapshots: BTreeMap<String, SnapshotState>,
    /// Most recently captured (or restored) snapshot; becomes `parent` of the next snapshot.
    pub head_snapshot: Option<String>,
    /// Monotonic count of snapshots ever taken on this VM (never decrements on delete).
    pub total_snapshots_taken: u64,
    /// Monotonic count of successful clones created from this VM (`++src_spec.clone_count` in
    /// `src/daemon/daemon.cpp:3430`, incremented for both auto-named and explicit `--name` clones).
    #[serde(default)]
    pub clone_count: usize,
    /// Modeled history flag tracking whether the VM has booted or moved its `head_snapshot` since
    /// the active snapshot was captured/restored (used for `Valid` vs. `Idempotent` classification).
    #[serde(default = "default_true")]
    pub dirty_since_snapshot: bool,
}

impl VmState {
    pub fn new_launched(spec: ResourceSpec) -> Self {
        Self {
            lifecycle: LifecycleState::Running,
            spec,
            boot_era: 1,
            snapshots: BTreeMap::new(),
            head_snapshot: None,
            total_snapshots_taken: 0,
            clone_count: 0,
            dirty_since_snapshot: true,
        }
    }

    pub fn new_cloned(spec: ResourceSpec) -> Self {
        Self {
            lifecycle: LifecycleState::Stopped,
            spec,
            boot_era: 0,
            snapshots: BTreeMap::new(),
            head_snapshot: None,
            total_snapshots_taken: 0,
            clone_count: 0,
            dirty_since_snapshot: true,
        }
    }

    /// Direct child snapshot names whose `parent` is `snapshot_name`.
    pub fn children_of(&self, snapshot_name: &str) -> BTreeSet<String> {
        self.snapshots
            .values()
            .filter(|snap| snap.parent.as_deref() == Some(snapshot_name))
            .map(|snap| snap.name.clone())
            .collect()
    }
}

/// Global Multipass daemon state tracked by the model.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MultipassState {
    /// Currently existing instances on the daemon.
    pub vms: BTreeMap<String, VmState>,
    /// Instances previously launched in this session and permanently deleted via `delete --force`.
    /// Because these names are permanently purged on the daemon, reusing them via `launch` or
    /// `clone` is valid (distinct from Multipass's soft-deleted/retained `delete` state, which is
    /// not modeled by this `delete --force`-only PBT suite).
    pub deleted_vms: BTreeSet<String>,
}

impl MultipassState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn instance_count(&self) -> usize {
        self.vms.len()
    }

    pub fn running_count(&self) -> usize {
        self.vms
            .values()
            .filter(|vm| vm.lifecycle == LifecycleState::Running)
            .count()
    }

    pub fn existing_vm_names(&self) -> Vec<String> {
        self.vms.keys().cloned().collect()
    }
}
