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
    ExpectedOutcome, ModelConfig, MultipassAction, MultipassState, check_action_legality, predict,
};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnotatedStep {
    pub action: MultipassAction,
    pub expected_outcome: ExpectedOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("illegal action at step {step_index}: {reason}")]
pub struct CandidateValidationError {
    pub step_index: usize,
    pub reason: String,
}

/// Validates a raw action slice from `s0` against all `ModelConfig` caps, capability/scope flags,
/// and `check_action_legality` preconditions, returning each step annotated with its predicted outcome.
pub fn validate_action_sequence(
    actions: &[MultipassAction],
    config: &ModelConfig,
) -> Result<Vec<AnnotatedStep>, CandidateValidationError> {
    validate_config_for_walk(config)?;
    if actions.is_empty() {
        return Err(CandidateValidationError {
            step_index: 0,
            reason: "action sequence must not be empty".to_string(),
        });
    }

    let mut state = MultipassState::new();
    let mut annotated = Vec::with_capacity(actions.len());
    for (step_index, action) in actions.iter().enumerate() {
        let outcome = validate_step_in_place(&mut state, step_index, action, None, config)?;
        annotated.push(AnnotatedStep {
            action: action.clone(),
            expected_outcome: outcome,
        });
    }
    Ok(annotated)
}

/// Returns `true` iff `candidate` is non-empty, passes `check_action_legality` from `s0` at every
/// step, and preserves each step's `AnnotatedStep::expected_outcome`.
pub fn validate_candidate_walk(candidate: &[AnnotatedStep], config: &ModelConfig) -> bool {
    if validate_config_for_walk(config).is_err() || candidate.is_empty() {
        return false;
    }

    let mut state = MultipassState::new();
    for (step_index, step) in candidate.iter().enumerate() {
        if validate_step_in_place(
            &mut state,
            step_index,
            &step.action,
            Some(step.expected_outcome),
            config,
        )
        .is_err()
        {
            return false;
        }
    }
    true
}

fn validate_config_for_walk(config: &ModelConfig) -> Result<(), CandidateValidationError> {
    if let Err(err) = config.validate() {
        return Err(CandidateValidationError {
            step_index: 0,
            reason: format!("invalid model configuration: {err}"),
        });
    }
    if config.pinned_image.trim().is_empty() {
        return Err(CandidateValidationError {
            step_index: 0,
            reason: "pinned_image in ModelConfig must not be empty".to_string(),
        });
    }
    Ok(())
}

fn validate_step_in_place(
    state: &mut MultipassState,
    step_index: usize,
    action: &MultipassAction,
    required_outcome: Option<ExpectedOutcome>,
    config: &ModelConfig,
) -> Result<ExpectedOutcome, CandidateValidationError> {
    let pred = predict(state, action);
    if let Some(expected) = required_outcome
        && pred.outcome != expected
    {
        return Err(CandidateValidationError {
            step_index,
            reason: format!(
                "predicted outcome changed from {expected} to {}",
                pred.outcome
            ),
        });
    }

    check_action_legality(state, action, &pred, config)
        .map_err(|reason| CandidateValidationError { step_index, reason })?;

    *state = pred.next_state;
    Ok(pred.outcome)
}
