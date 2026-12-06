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

pub mod campaign;
pub mod coverage;
pub mod generator;

pub use crate::trace::ScenarioWeights;
pub use campaign::{CampaignConfig, CampaignRunner, CampaignSummary, CaseBrief, derive_case_seed};
pub use coverage::{
    AtomCount, BatchShape, BootTransitionKind, ClassCount, CoverageAtom, CoverageReport,
    CoverageScope, ExecutedCampaignTracker, FamilyCount, PlannedCoverageTracker, SnapshotPosition,
    representative_action_for_schema, schema_atoms, transition_atoms,
};
pub use generator::{
    ExplorationStrategy, GENERATOR_VERSION, Generator, GeneratorConfig, GeneratorError,
    TargetBucket, classify_target_bucket,
};
