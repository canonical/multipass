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

pub mod shrinker;
pub mod validate;

pub use shrinker::{
    DEFAULT_CLI_MAX_REPLAYS, DEFAULT_SIM_MAX_REPLAYS, ShrinkConfig, ShrinkError, ShrinkOutcome,
    ShrinkPassStats, ShrinkProgressEvent, ShrinkSummary, Shrinker,
};
pub use validate::{
    AnnotatedStep, CandidateValidationError, validate_action_sequence, validate_candidate_walk,
};
