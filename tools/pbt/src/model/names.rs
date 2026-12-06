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

use crate::model::state::MultipassState;
use rand::{Rng, RngExt};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const ALNUM: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// Collision-free deterministic name generator for unique VM and snapshot names.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NameAllocator {
    minted_vms: BTreeSet<String>,
    minted_snapshots: BTreeSet<String>,
}

impl NameAllocator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_existing_state(&mut self, state: &MultipassState) {
        for (vm_name, vm) in &state.vms {
            self.minted_vms.insert(vm_name.clone());
            for snap_name in vm.snapshots.keys() {
                self.minted_snapshots.insert(snap_name.clone());
            }
        }
        for deleted in &state.deleted_vms {
            self.minted_vms.insert(deleted.clone());
        }
    }

    /// Generates a guaranteed-unique valid Multipass hostname `pbt-<8_alnum>`.
    pub fn next_vm_name<R: Rng + ?Sized>(&mut self, state: &MultipassState, rng: &mut R) -> String {
        loop {
            let slug = random_alnum(rng, 8);
            let candidate = format!("pbt-{slug}");
            if !state.vms.contains_key(&candidate)
                && !state.deleted_vms.contains(&candidate)
                && self.minted_vms.insert(candidate.clone())
            {
                return candidate;
            }
        }
    }

    /// Generates a guaranteed-unique valid snapshot name `snap-<6_alnum>`.
    pub fn next_snapshot_name<R: Rng + ?Sized>(&mut self, rng: &mut R) -> String {
        loop {
            let slug = random_alnum(rng, 6);
            let candidate = format!("snap-{slug}");
            if self.minted_snapshots.insert(candidate.clone()) {
                return candidate;
            }
        }
    }
}

pub(crate) fn random_alnum<R: Rng + ?Sized>(rng: &mut R, len: usize) -> String {
    (0..len)
        .map(|_| {
            let idx = rng.random_range(0..ALNUM.len());
            ALNUM[idx] as char
        })
        .collect()
}

/// Returns `true` iff `name` matches Multipass's auto-generated `snapshot<digits>` pattern.
pub fn is_auto_snapshot_name(name: &str) -> bool {
    name.strip_prefix("snapshot")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Deterministic, RNG-free fresh VM probe name guaranteed absent from `pre_state` and `avoid`.
pub fn fresh_probe_vm_name(pre_state: &MultipassState, avoid: Option<&str>) -> String {
    let mut idx = 0_u64;
    loop {
        let candidate = format!("pbt-probe{idx}");
        if !pre_state.vms.contains_key(&candidate)
            && !pre_state.deleted_vms.contains(&candidate)
            && avoid != Some(candidate.as_str())
        {
            return candidate;
        }
        idx += 1;
    }
}

/// Deterministic, RNG-free fresh snapshot probe name guaranteed absent from all VMs in `pre_state`.
pub fn fresh_probe_snapshot_name(pre_state: &MultipassState) -> String {
    let mut idx = 0_u64;
    loop {
        let candidate = format!("snap-probe{idx}");
        let exists = pre_state
            .vms
            .values()
            .any(|vm| vm.snapshots.contains_key(&candidate));
        if !exists {
            return candidate;
        }
        idx += 1;
    }
}
