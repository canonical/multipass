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

pub mod action;
pub mod legality;
pub mod names;
pub mod observer;
pub mod predict;
pub mod schema;
pub mod state;

pub use action::{ActionTargetRef, CommandFamily, MultipassAction, ScenarioClass, TargetSelector};
pub use legality::{action_schemas, check_action_legality};
pub use names::{
    NameAllocator, fresh_probe_snapshot_name, fresh_probe_vm_name, is_auto_snapshot_name,
};
pub use observer::{
    BootIdentityChecker, BootIdentityReason, DetailedSnapshotObs, ExpectedInstanceObs,
    ExpectedObservable, ExpectedSnapshotObs, InfoEntryObs, ListEntryObs, Mismatch, MismatchKind,
    RawObservation, ResourceSettingsObs, SnapshotsDetailedMap, SnapshotsShortMap,
    compare_observation, project_observable,
};
pub use predict::{
    ExpectedOutcome, RejectionKind, TransitionPrediction, is_valid_hostname, predict,
};
pub use schema::{
    ActionSchema, CloneNamingSchema, InstantiationSource, InvalidResourceKind,
    ProbeInstantiationSource, RngInstantiationSource, SingleVmTargetSchema, SnapshotNamingSchema,
    SnapshotTargetSchema, TargetBucket, TargetSchema, instantiate, instantiate_probe,
    instantiate_with,
};
pub use state::{
    ConfigError, LifecycleState, ModelConfig, MultipassState, ResourceSpec, SnapshotState, VmState,
    format_human_readable_bytes, format_human_readable_mib,
};
