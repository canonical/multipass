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

use crate::adapter::{AdapterError, MultipassAdapter};
use crate::model::{
    LifecycleState, ModelConfig, MultipassAction, MultipassState, TargetSelector,
    is_auto_snapshot_name, is_valid_hostname, predict,
};
use crate::runner::{CleanupPolicy, RunControl, RunnerOptions, TestRunner};
use crate::shrink::validate::{
    AnnotatedStep, CandidateValidationError, validate_action_sequence, validate_candidate_walk,
};
use crate::trace::{
    ExecutionPhase, FailureKind, FailureSignature, PhaseAdapterError, ShrinkProvenance,
    TraceArtifact, TraceStatus, TraceValidationError,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use thiserror::Error;

pub const DEFAULT_SIM_MAX_REPLAYS: usize = 200;
pub const DEFAULT_CLI_MAX_REPLAYS: usize = 50;

#[derive(Debug, Clone)]
pub struct ShrinkConfig {
    pub max_replays: usize,
    pub allow_infrastructure_failures: bool,
    pub cleanup_policy: CleanupPolicy,
}

impl Default for ShrinkConfig {
    fn default() -> Self {
        Self {
            max_replays: DEFAULT_SIM_MAX_REPLAYS,
            allow_infrastructure_failures: false,
            cleanup_policy: CleanupPolicy::Always,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ShrinkError {
    #[error(transparent)]
    InvalidTrace(#[from] TraceValidationError),
    #[error("trace has no recorded failure_signature to shrink (status: {status})")]
    NothingToShrink { status: TraceStatus },
    #[error("trace has zero actions to shrink")]
    EmptyActions,
    #[error("trace failing_step {failing_step} is out of bounds for {action_count} action(s)")]
    FailingStepOutOfBounds {
        failing_step: usize,
        action_count: usize,
    },
    #[error("cannot shrink a 0-step setup failure in phase `{phase}`")]
    SetupFailureNotShrinkable { phase: ExecutionPhase },
    #[error(
        "refusing to shrink AdapterInfrastructure failure `{signature}` without `--allow-infra-shrink`"
    )]
    InfrastructureFailureNotShrinkable { signature: FailureSignature },
    #[error("max_replays must be at least 1")]
    ZeroMaxReplays,
    #[error("baseline prefix violates model configuration before replay: {0}")]
    IllegalBaselineWalk(#[from] CandidateValidationError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShrinkPassStats {
    pub pass_name: String,
    pub candidates_considered: usize,
    pub candidates_rejected_offline: usize,
    pub candidates_skipped_duplicate: usize,
    pub replays_executed: usize,
    pub reductions_accepted: usize,
    pub steps_after_pass: usize,
}

impl ShrinkPassStats {
    fn new(pass_name: &str, initial_steps: usize) -> Self {
        Self {
            pass_name: pass_name.to_string(),
            candidates_considered: 0,
            candidates_rejected_offline: 0,
            candidates_skipped_duplicate: 0,
            replays_executed: 0,
            reductions_accepted: 0,
            steps_after_pass: initial_steps,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShrinkSummary {
    pub target_signature: FailureSignature,
    pub baseline_reproduced: bool,
    pub original_action_count: usize,
    /// Length of the first verified baseline after Pass 1 (`Some` iff `baseline_reproduced`).
    pub baseline_action_count: Option<usize>,
    /// Length of the final minimized incumbent (`Some` iff `baseline_reproduced`).
    pub final_action_count: Option<usize>,
    pub max_replays: usize,
    pub replays_used: usize,
    pub candidates_rejected_offline: usize,
    pub candidates_skipped_duplicate: usize,
    pub budget_exhausted: bool,
    #[serde(default)]
    pub cancelled: bool,
    pub aborted_by_infrastructure_error: Option<PhaseAdapterError>,
    pub passes: Vec<ShrinkPassStats>,
    pub total_duration_ms: u64,
}

impl ShrinkSummary {
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let formatted = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(path, format!("{formatted}\n"))
    }
}

#[derive(Debug, Clone)]
pub enum ShrinkProgressEvent {
    ReplayStarted {
        pass_name: String,
        replay_index: usize,
        max_replays: usize,
        candidate_len: usize,
        best_len: Option<usize>,
    },
    ReductionAccepted {
        pass_name: String,
        new_len: usize,
        replays_used: usize,
        max_replays: usize,
    },
}

#[derive(Debug, Clone)]
pub enum ShrinkOutcome {
    Minimized {
        trace: TraceArtifact,
        summary: ShrinkSummary,
    },
    BaselineNotReproducible {
        last_attempt: TraceArtifact,
        summary: ShrinkSummary,
    },
    AbortedWithoutIncumbent {
        last_attempt: TraceArtifact,
        error: PhaseAdapterError,
        summary: ShrinkSummary,
    },
    CancelledBeforeBaseline {
        summary: ShrinkSummary,
    },
}

enum CandidateEval {
    Accepted {
        trace: TraceArtifact,
        annotated: Vec<AnnotatedStep>,
    },
    DidNotMatch {
        trace: TraceArtifact,
    },
    SkippedDuplicate,
    BudgetExhausted,
    Cancelled,
    AbortedInfrastructure {
        trace: TraceArtifact,
        error: PhaseAdapterError,
    },
}

struct ShrinkSession<'a, A: MultipassAdapter, F: FnMut(ShrinkProgressEvent)> {
    adapter: &'a mut A,
    config: &'a ModelConfig,
    shrink_config: &'a ShrinkConfig,
    target_signature: FailureSignature,
    tested: HashSet<Vec<MultipassAction>>,
    replays_used: usize,
    candidates_rejected_offline: usize,
    candidates_skipped_duplicate: usize,
    budget_exhausted: bool,
    cancelled: bool,
    aborted_by_infrastructure_error: Option<PhaseAdapterError>,
    passes: Vec<ShrinkPassStats>,
    start_time: Instant,
    cancel: Option<&'a AtomicBool>,
    pause: Option<&'a AtomicBool>,
    best_len: Option<usize>,
    on_event: &'a mut F,
}

impl<'a, A: MultipassAdapter, F: FnMut(ShrinkProgressEvent)> ShrinkSession<'a, A, F> {
    fn new(
        adapter: &'a mut A,
        config: &'a ModelConfig,
        shrink_config: &'a ShrinkConfig,
        target_signature: FailureSignature,
        cancel: Option<&'a AtomicBool>,
        pause: Option<&'a AtomicBool>,
        on_event: &'a mut F,
    ) -> Self {
        Self {
            adapter,
            config,
            shrink_config,
            target_signature,
            tested: HashSet::new(),
            replays_used: 0,
            candidates_rejected_offline: 0,
            candidates_skipped_duplicate: 0,
            budget_exhausted: false,
            cancelled: false,
            aborted_by_infrastructure_error: None,
            passes: Vec::new(),
            start_time: Instant::now(),
            cancel,
            pause,
            best_len: None,
            on_event,
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
    }

    fn wait_while_paused(&self) -> bool {
        while !self.is_cancelled() && self.pause.is_some_and(|p| p.load(Ordering::Relaxed)) {
            thread::sleep(Duration::from_millis(25));
        }
        self.is_cancelled()
    }

    fn build_summary(
        self,
        original_action_count: usize,
        baseline_action_count: Option<usize>,
        final_action_count: Option<usize>,
    ) -> ShrinkSummary {
        ShrinkSummary {
            target_signature: self.target_signature,
            baseline_reproduced: baseline_action_count.is_some(),
            original_action_count,
            baseline_action_count,
            final_action_count,
            max_replays: self.shrink_config.max_replays,
            replays_used: self.replays_used,
            candidates_rejected_offline: self.candidates_rejected_offline,
            candidates_skipped_duplicate: self.candidates_skipped_duplicate,
            budget_exhausted: self.budget_exhausted,
            cancelled: self.cancelled,
            aborted_by_infrastructure_error: self.aborted_by_infrastructure_error,
            passes: self.passes,
            total_duration_ms: self.start_time.elapsed().as_millis() as u64,
        }
    }

    fn evaluate_validated_actions(
        &mut self,
        actions: &[MultipassAction],
        pass: &mut ShrinkPassStats,
    ) -> CandidateEval {
        if self.wait_while_paused() {
            self.cancelled = true;
            return CandidateEval::Cancelled;
        }
        if self.tested.contains(actions) {
            pass.candidates_skipped_duplicate += 1;
            self.candidates_skipped_duplicate += 1;
            return CandidateEval::SkippedDuplicate;
        }
        if self.replays_used >= self.shrink_config.max_replays {
            self.budget_exhausted = true;
            return CandidateEval::BudgetExhausted;
        }

        self.tested.insert(actions.to_vec());
        self.replays_used += 1;
        pass.replays_executed += 1;

        (self.on_event)(ShrinkProgressEvent::ReplayStarted {
            pass_name: pass.pass_name.clone(),
            replay_index: self.replays_used,
            max_replays: self.shrink_config.max_replays,
            candidate_len: actions.len(),
            best_len: self.best_len,
        });

        let options = RunnerOptions {
            cleanup_policy: self.shrink_config.cleanup_policy,
            generation: None,
        };
        let control = RunControl {
            cancel: self.cancel,
            pause: self.pause,
            pacing_delay_ms: 0,
        };
        let mut run = TestRunner::run_actions_with_hooks(
            self.adapter,
            self.config,
            actions,
            &options,
            control,
            &mut |_| {},
        )
        .expect("ModelConfig already validated in Shrinker preflight");

        if run.failure_signature.as_ref() == Some(&self.target_signature) {
            let end = run
                .failing_step
                .map(|k| k + 1)
                .unwrap_or(run.actions.len())
                .min(run.actions.len());
            run.actions.truncate(end);
            self.tested.insert(run.actions.clone());
            self.best_len = Some(run.actions.len());
            (self.on_event)(ShrinkProgressEvent::ReductionAccepted {
                pass_name: pass.pass_name.clone(),
                new_len: run.actions.len(),
                replays_used: self.replays_used,
                max_replays: self.shrink_config.max_replays,
            });
            let annotated = validate_action_sequence(&run.actions, self.config)
                .expect("prefix of validated sequence from s0 remains valid");
            return CandidateEval::Accepted {
                trace: run,
                annotated,
            };
        }

        if run.status == TraceStatus::Cancelled {
            self.cancelled = true;
            return CandidateEval::Cancelled;
        }

        if run.status == TraceStatus::InfrastructureError {
            let error = extract_infrastructure_error(&run);
            self.aborted_by_infrastructure_error = Some(error.clone());
            return CandidateEval::AbortedInfrastructure { trace: run, error };
        }

        CandidateEval::DidNotMatch { trace: run }
    }

    fn try_annotated_candidate(
        &mut self,
        candidate: Vec<AnnotatedStep>,
        incumbent: &mut TraceArtifact,
        incumbent_steps: &mut Vec<AnnotatedStep>,
        pass: &mut ShrinkPassStats,
    ) -> Result<bool, ()> {
        if self.wait_while_paused() {
            self.cancelled = true;
            return Err(());
        }
        pass.candidates_considered += 1;
        if !validate_candidate_walk(&candidate, self.config) {
            pass.candidates_rejected_offline += 1;
            self.candidates_rejected_offline += 1;
            return Ok(false);
        }

        let actions: Vec<MultipassAction> = candidate.iter().map(|s| s.action.clone()).collect();
        match self.evaluate_validated_actions(&actions, pass) {
            CandidateEval::Accepted { trace, annotated } => {
                *incumbent = trace;
                *incumbent_steps = annotated;
                pass.reductions_accepted += 1;
                Ok(true)
            }
            CandidateEval::DidNotMatch { .. } | CandidateEval::SkippedDuplicate => Ok(false),
            CandidateEval::BudgetExhausted
            | CandidateEval::Cancelled
            | CandidateEval::AbortedInfrastructure { .. } => Err(()),
        }
    }

    /// Pass 2: Whole-VM history elimination in reverse first-seen order.
    fn pass_whole_vm_elimination(
        &mut self,
        incumbent: &mut TraceArtifact,
        incumbent_steps: &mut Vec<AnnotatedStep>,
    ) -> Result<bool, ()> {
        let mut pass = ShrinkPassStats::new("whole_vm_elimination", incumbent_steps.len());
        let vms = collect_distinct_vms_in_order(incumbent_steps);
        let mut any_reduced = false;

        for target_vm in vms.into_iter().rev() {
            let (candidate, changed) = strip_vm_from_steps(incumbent_steps, &target_vm);
            if !changed {
                continue;
            }
            match self.try_annotated_candidate(candidate, incumbent, incumbent_steps, &mut pass) {
                Ok(true) => {
                    any_reduced = true;
                }
                Ok(false) => {}
                Err(()) => {
                    pass.steps_after_pass = incumbent_steps.len();
                    self.passes.push(pass);
                    return Err(());
                }
            }
        }

        pass.steps_after_pass = incumbent_steps.len();
        self.passes.push(pass);
        Ok(any_reduced)
    }

    /// Pass 3: Explicit 3-phase chunk removal (`> 2` disjoint -> all pairs -> all singletons).
    fn pass_chunk_removal(
        &mut self,
        incumbent: &mut TraceArtifact,
        incumbent_steps: &mut Vec<AnnotatedStep>,
    ) -> Result<bool, ()> {
        let mut pass = ShrinkPassStats::new("chunk_removal", incumbent_steps.len());
        let mut any_reduced = false;

        // Phase 3a: Coarse disjoint chunks (> 2)
        let mut chunk_size = incumbent_steps.len() / 2;
        while chunk_size > 2 {
            let mut offset = 0;
            while offset + chunk_size <= incumbent_steps.len() && incumbent_steps.len() > chunk_size
            {
                let mut candidate = Vec::with_capacity(incumbent_steps.len() - chunk_size);
                candidate.extend_from_slice(&incumbent_steps[..offset]);
                candidate.extend_from_slice(&incumbent_steps[offset + chunk_size..]);
                match self.try_annotated_candidate(candidate, incumbent, incumbent_steps, &mut pass)
                {
                    Ok(true) => {
                        any_reduced = true;
                    }
                    Ok(false) => {
                        offset += chunk_size;
                    }
                    Err(()) => {
                        pass.steps_after_pass = incumbent_steps.len();
                        self.passes.push(pass);
                        return Err(());
                    }
                }
            }
            chunk_size = (chunk_size / 2).min(incumbent_steps.len() / 2);
        }

        // Phase 3b: All sliding adjacent pairs (size == 2)
        let mut start = 0;
        while incumbent_steps.len() >= 3 && start + 2 <= incumbent_steps.len() {
            let mut candidate = Vec::with_capacity(incumbent_steps.len() - 2);
            candidate.extend_from_slice(&incumbent_steps[..start]);
            candidate.extend_from_slice(&incumbent_steps[start + 2..]);
            match self.try_annotated_candidate(candidate, incumbent, incumbent_steps, &mut pass) {
                Ok(true) => {
                    any_reduced = true;
                }
                Ok(false) => {
                    start += 1;
                }
                Err(()) => {
                    pass.steps_after_pass = incumbent_steps.len();
                    self.passes.push(pass);
                    return Err(());
                }
            }
        }

        // Phase 3c: All singletons (size == 1)
        let mut idx = 0;
        while incumbent_steps.len() >= 2 && idx < incumbent_steps.len() {
            let mut candidate = Vec::with_capacity(incumbent_steps.len() - 1);
            candidate.extend_from_slice(&incumbent_steps[..idx]);
            candidate.extend_from_slice(&incumbent_steps[idx + 1..]);
            match self.try_annotated_candidate(candidate, incumbent, incumbent_steps, &mut pass) {
                Ok(true) => {
                    any_reduced = true;
                }
                Ok(false) => {
                    idx += 1;
                }
                Err(()) => {
                    pass.steps_after_pass = incumbent_steps.len();
                    self.passes.push(pass);
                    return Err(());
                }
            }
        }

        pass.steps_after_pass = incumbent_steps.len();
        self.passes.push(pass);
        Ok(any_reduced)
    }

    /// Pass 4: Target-set reduction via `MultipassAction::target_selector` / `with_target_selector`.
    fn pass_target_reduction(
        &mut self,
        incumbent: &mut TraceArtifact,
        incumbent_steps: &mut Vec<AnnotatedStep>,
    ) -> Result<bool, ()> {
        let mut pass = ShrinkPassStats::new("target_reduction", incumbent_steps.len());
        let mut any_reduced = false;

        let mut idx = 0;
        while idx < incumbent_steps.len() {
            let Some(selector) = incumbent_steps[idx].action.target_selector().cloned() else {
                idx += 1;
                continue;
            };

            let mut step_shrank = false;
            match selector {
                TargetSelector::All => {
                    let existing_vms = state_before_step(incumbent_steps, idx).existing_vm_names();
                    for vm in &existing_vms {
                        let mut candidate = incumbent_steps.clone();
                        candidate[idx].action = candidate[idx]
                            .action
                            .with_target_selector(TargetSelector::Names(vec![vm.clone()]))
                            .expect("action returned Some from target_selector()");
                        match self.try_annotated_candidate(
                            candidate,
                            incumbent,
                            incumbent_steps,
                            &mut pass,
                        ) {
                            Ok(true) => {
                                any_reduced = true;
                                step_shrank = true;
                                break;
                            }
                            Ok(false) => {}
                            Err(()) => {
                                pass.steps_after_pass = incumbent_steps.len();
                                self.passes.push(pass);
                                return Err(());
                            }
                        }
                    }

                    if !step_shrank && existing_vms.len() > 2 && self.config.enable_multi_target {
                        'pairs: for i in 0..existing_vms.len() {
                            for j in (i + 1)..existing_vms.len() {
                                let mut candidate = incumbent_steps.clone();
                                candidate[idx].action = candidate[idx]
                                    .action
                                    .with_target_selector(TargetSelector::Names(vec![
                                        existing_vms[i].clone(),
                                        existing_vms[j].clone(),
                                    ]))
                                    .expect("action returned Some from target_selector()");
                                match self.try_annotated_candidate(
                                    candidate,
                                    incumbent,
                                    incumbent_steps,
                                    &mut pass,
                                ) {
                                    Ok(true) => {
                                        any_reduced = true;
                                        step_shrank = true;
                                        break 'pairs;
                                    }
                                    Ok(false) => {}
                                    Err(()) => {
                                        pass.steps_after_pass = incumbent_steps.len();
                                        self.passes.push(pass);
                                        return Err(());
                                    }
                                }
                            }
                        }
                    }
                }
                TargetSelector::Names(names) if names.len() >= 2 => {
                    for drop_pos in 0..names.len() {
                        let mut reduced_names = Vec::with_capacity(names.len() - 1);
                        for (pos, item) in names.iter().enumerate() {
                            if pos != drop_pos {
                                reduced_names.push(item.clone());
                            }
                        }
                        let mut candidate = incumbent_steps.clone();
                        candidate[idx].action = candidate[idx]
                            .action
                            .with_target_selector(TargetSelector::Names(reduced_names))
                            .expect("action returned Some from target_selector()");
                        match self.try_annotated_candidate(
                            candidate,
                            incumbent,
                            incumbent_steps,
                            &mut pass,
                        ) {
                            Ok(true) => {
                                any_reduced = true;
                                step_shrank = true;
                                break;
                            }
                            Ok(false) => {}
                            Err(()) => {
                                pass.steps_after_pass = incumbent_steps.len();
                                self.passes.push(pass);
                                return Err(());
                            }
                        }
                    }
                }
                TargetSelector::Names(_) => {}
            }

            if !step_shrank {
                idx += 1;
            }
        }

        pass.steps_after_pass = incumbent_steps.len();
        self.passes.push(pass);
        Ok(any_reduced)
    }

    /// Pass 5: Generic parameter & identifier canonicalization driven entirely by `MultipassAction` hooks.
    fn pass_parameter_canonicalization(
        &mut self,
        incumbent: &mut TraceArtifact,
        incumbent_steps: &mut Vec<AnnotatedStep>,
    ) -> Result<(), ()> {
        let mut pass = ShrinkPassStats::new("parameter_canonicalization", incumbent_steps.len());
        let cfg = self.config;

        if let Err(()) =
            self.canonicalize_stepwise_or_batch(incumbent, incumbent_steps, &mut pass, |step| {
                step.action
                    .with_minimal_resources(step.expected_outcome, cfg)
            })
        {
            pass.steps_after_pass = incumbent_steps.len();
            self.passes.push(pass);
            return Err(());
        }

        if let Err(()) =
            self.canonicalize_stepwise_or_batch(incumbent, incumbent_steps, &mut pass, |step| {
                step.action.without_optional_metadata()
            })
        {
            pass.steps_after_pass = incumbent_steps.len();
            self.passes.push(pass);
            return Err(());
        }

        if let Err(()) = self.canonicalize_redundant_flags(incumbent, incumbent_steps, &mut pass) {
            pass.steps_after_pass = incumbent_steps.len();
            self.passes.push(pass);
            return Err(());
        }

        if let Some(renamed) = build_canonical_rename_candidate(incumbent_steps)
            && let Err(()) =
                self.try_annotated_candidate(renamed, incumbent, incumbent_steps, &mut pass)
        {
            pass.steps_after_pass = incumbent_steps.len();
            self.passes.push(pass);
            return Err(());
        }

        pass.steps_after_pass = incumbent_steps.len();
        self.passes.push(pass);
        Ok(())
    }

    fn canonicalize_stepwise_or_batch(
        &mut self,
        incumbent: &mut TraceArtifact,
        incumbent_steps: &mut Vec<AnnotatedStep>,
        pass: &mut ShrinkPassStats,
        mut simplify: impl FnMut(&AnnotatedStep) -> Option<MultipassAction>,
    ) -> Result<(), ()> {
        let mut all_simplified = incumbent_steps.clone();
        let mut changed_count = 0_usize;
        for step in &mut all_simplified {
            if let Some(new_action) = simplify(step) {
                step.action = new_action;
                changed_count += 1;
            }
        }
        if changed_count == 0 {
            return Ok(());
        }
        if self.try_annotated_candidate(all_simplified, incumbent, incumbent_steps, pass)? {
            return Ok(());
        }

        if changed_count >= 2 {
            let mut idx = 0;
            while idx < incumbent_steps.len() {
                if let Some(new_action) = simplify(&incumbent_steps[idx]) {
                    let mut one_simplified = incumbent_steps.clone();
                    one_simplified[idx].action = new_action;
                    let _ = self.try_annotated_candidate(
                        one_simplified,
                        incumbent,
                        incumbent_steps,
                        pass,
                    )?;
                }
                idx += 1;
            }
        }
        Ok(())
    }

    fn canonicalize_redundant_flags(
        &mut self,
        incumbent: &mut TraceArtifact,
        incumbent_steps: &mut Vec<AnnotatedStep>,
        pass: &mut ShrinkPassStats,
    ) -> Result<(), ()> {
        let mut idx = 0;
        while idx < incumbent_steps.len() {
            if let Some(simpler_action) = incumbent_steps[idx].action.without_redundant_flags() {
                let pre_state = state_before_step(incumbent_steps, idx);
                let orig_pred = predict(&pre_state, &incumbent_steps[idx].action);
                let simpler_pred = predict(&pre_state, &simpler_action);
                if simpler_pred.outcome == orig_pred.outcome
                    && simpler_pred.next_state == orig_pred.next_state
                {
                    let mut candidate = incumbent_steps.clone();
                    candidate[idx].action = simpler_action;
                    let _ =
                        self.try_annotated_candidate(candidate, incumbent, incumbent_steps, pass)?;
                }
            }
            idx += 1;
        }
        Ok(())
    }
}

pub struct Shrinker;

impl Shrinker {
    /// Minimizes `input_trace` while preserving its exact recorded `FailureSignature`.
    pub fn shrink_trace<A: MultipassAdapter>(
        adapter: &mut A,
        input_trace: &TraceArtifact,
        shrink_config: &ShrinkConfig,
    ) -> Result<ShrinkOutcome, ShrinkError> {
        Self::shrink_trace_with_hooks(adapter, input_trace, shrink_config, None, None, &mut |_| {})
    }

    /// Minimizes `input_trace` with safe-boundary pause/stop control and live progress callbacks.
    pub fn shrink_trace_with_hooks<A, F>(
        adapter: &mut A,
        input_trace: &TraceArtifact,
        shrink_config: &ShrinkConfig,
        cancel: Option<&AtomicBool>,
        pause: Option<&AtomicBool>,
        on_event: &mut F,
    ) -> Result<ShrinkOutcome, ShrinkError>
    where
        A: MultipassAdapter,
        F: FnMut(ShrinkProgressEvent),
    {
        input_trace.validate()?;
        if shrink_config.max_replays == 0 {
            return Err(ShrinkError::ZeroMaxReplays);
        }
        if input_trace.actions.is_empty() {
            return Err(ShrinkError::EmptyActions);
        }
        if let Some(failing_step) = input_trace.failing_step
            && failing_step >= input_trace.actions.len()
        {
            return Err(ShrinkError::FailingStepOutOfBounds {
                failing_step,
                action_count: input_trace.actions.len(),
            });
        }
        let Some(target_signature) = input_trace.failure_signature.clone() else {
            return Err(ShrinkError::NothingToShrink {
                status: input_trace.status,
            });
        };

        if let FailureKind::AdapterInfrastructure { phase, .. } = &target_signature.kind {
            match phase {
                ExecutionPhase::Preflight | ExecutionPhase::InitialReset => {
                    return Err(ShrinkError::SetupFailureNotShrinkable { phase: *phase });
                }
                ExecutionPhase::StepMutation | ExecutionPhase::StepObservation => {
                    if !shrink_config.allow_infrastructure_failures {
                        return Err(ShrinkError::InfrastructureFailureNotShrinkable {
                            signature: target_signature,
                        });
                    }
                }
            }
        }

        let original_action_count = input_trace.actions.len();
        let prefix_len = input_trace
            .failing_step
            .map(|k| k + 1)
            .unwrap_or(original_action_count);

        let _validated_prefix =
            validate_action_sequence(&input_trace.actions[..prefix_len], &input_trace.config)?;

        let mut session = ShrinkSession::new(
            adapter,
            &input_trace.config,
            shrink_config,
            target_signature,
            cancel,
            pause,
            on_event,
        );

        let mut p1 = ShrinkPassStats::new("prefix_truncation", original_action_count);
        p1.candidates_considered += 1;

        let (mut incumbent, mut incumbent_steps) = match session
            .evaluate_validated_actions(&input_trace.actions[..prefix_len], &mut p1)
        {
            CandidateEval::Accepted { trace, annotated } => {
                if trace.actions.len() < original_action_count {
                    p1.reductions_accepted += 1;
                }
                p1.steps_after_pass = trace.actions.len();
                session.passes.push(p1);
                (trace, annotated)
            }
            CandidateEval::AbortedInfrastructure { trace, error } => {
                p1.steps_after_pass = original_action_count;
                session.passes.push(p1);
                let summary = session.build_summary(original_action_count, None, None);
                return Ok(ShrinkOutcome::AbortedWithoutIncumbent {
                    last_attempt: trace,
                    error,
                    summary,
                });
            }
            CandidateEval::DidNotMatch { trace: prefix_run } => {
                if prefix_len < original_action_count {
                    if session.replays_used >= shrink_config.max_replays {
                        session.budget_exhausted = true;
                        p1.steps_after_pass = original_action_count;
                        session.passes.push(p1);
                        let summary = session.build_summary(original_action_count, None, None);
                        return Ok(ShrinkOutcome::BaselineNotReproducible {
                            last_attempt: prefix_run,
                            summary,
                        });
                    }

                    p1.candidates_considered += 1;
                    if validate_action_sequence(&input_trace.actions, &input_trace.config).is_err()
                    {
                        p1.candidates_rejected_offline += 1;
                        session.candidates_rejected_offline += 1;
                        p1.steps_after_pass = original_action_count;
                        session.passes.push(p1);
                        let summary = session.build_summary(original_action_count, None, None);
                        return Ok(ShrinkOutcome::BaselineNotReproducible {
                            last_attempt: prefix_run,
                            summary,
                        });
                    }

                    match session.evaluate_validated_actions(&input_trace.actions, &mut p1) {
                        CandidateEval::Accepted { trace, annotated } => {
                            if trace.actions.len() < original_action_count {
                                p1.reductions_accepted += 1;
                            }
                            p1.steps_after_pass = trace.actions.len();
                            session.passes.push(p1);
                            (trace, annotated)
                        }
                        CandidateEval::AbortedInfrastructure { trace, error } => {
                            p1.steps_after_pass = original_action_count;
                            session.passes.push(p1);
                            let summary = session.build_summary(original_action_count, None, None);
                            return Ok(ShrinkOutcome::AbortedWithoutIncumbent {
                                last_attempt: trace,
                                error,
                                summary,
                            });
                        }
                        CandidateEval::DidNotMatch { trace: full_run } => {
                            p1.steps_after_pass = original_action_count;
                            session.passes.push(p1);
                            let summary = session.build_summary(original_action_count, None, None);
                            return Ok(ShrinkOutcome::BaselineNotReproducible {
                                last_attempt: full_run,
                                summary,
                            });
                        }
                        CandidateEval::Cancelled => {
                            p1.steps_after_pass = original_action_count;
                            session.passes.push(p1);
                            let summary = session.build_summary(original_action_count, None, None);
                            return Ok(ShrinkOutcome::CancelledBeforeBaseline { summary });
                        }
                        CandidateEval::SkippedDuplicate | CandidateEval::BudgetExhausted => {
                            p1.steps_after_pass = original_action_count;
                            session.passes.push(p1);
                            let summary = session.build_summary(original_action_count, None, None);
                            return Ok(ShrinkOutcome::BaselineNotReproducible {
                                last_attempt: prefix_run,
                                summary,
                            });
                        }
                    }
                } else {
                    p1.steps_after_pass = original_action_count;
                    session.passes.push(p1);
                    let summary = session.build_summary(original_action_count, None, None);
                    return Ok(ShrinkOutcome::BaselineNotReproducible {
                        last_attempt: prefix_run,
                        summary,
                    });
                }
            }
            CandidateEval::Cancelled => {
                p1.steps_after_pass = original_action_count;
                session.passes.push(p1);
                let summary = session.build_summary(original_action_count, None, None);
                return Ok(ShrinkOutcome::CancelledBeforeBaseline { summary });
            }
            CandidateEval::SkippedDuplicate | CandidateEval::BudgetExhausted => {
                unreachable!("max_replays >= 1 and tested set starts empty")
            }
        };

        let baseline_action_count = incumbent.actions.len();

        let mut halted_early = false;
        loop {
            let mut loop_changed = false;

            match session.pass_whole_vm_elimination(&mut incumbent, &mut incumbent_steps) {
                Ok(changed) => loop_changed |= changed,
                Err(()) => {
                    halted_early = true;
                    break;
                }
            }

            match session.pass_chunk_removal(&mut incumbent, &mut incumbent_steps) {
                Ok(changed) => loop_changed |= changed,
                Err(()) => {
                    halted_early = true;
                    break;
                }
            }

            match session.pass_target_reduction(&mut incumbent, &mut incumbent_steps) {
                Ok(changed) => loop_changed |= changed,
                Err(()) => {
                    halted_early = true;
                    break;
                }
            }

            if !loop_changed || incumbent_steps.len() <= 1 {
                break;
            }
        }

        if !halted_early {
            let _ = session.pass_parameter_canonicalization(&mut incumbent, &mut incumbent_steps);
        }

        let final_len = incumbent.actions.len();
        let summary = session.build_summary(
            original_action_count,
            Some(baseline_action_count),
            Some(final_len),
        );

        let provenance = build_provenance(input_trace, final_len, summary.replays_used);
        incumbent.generation = None;
        incumbent.shrunk_from = Some(provenance);

        Ok(ShrinkOutcome::Minimized {
            trace: incumbent,
            summary,
        })
    }
}

fn build_provenance(
    input_trace: &TraceArtifact,
    shrunk_action_count: usize,
    invocation_replays_used: usize,
) -> ShrinkProvenance {
    if let Some(prev) = &input_trace.shrunk_from {
        ShrinkProvenance {
            root_action_count: prev.root_action_count,
            root_failing_step: prev.root_failing_step,
            root_generation: prev
                .root_generation
                .clone()
                .or_else(|| input_trace.generation.clone()),
            parent_action_count: input_trace.actions.len(),
            shrunk_action_count,
            invocation_replays_used,
            total_replays_used: prev
                .total_replays_used
                .saturating_add(invocation_replays_used),
            shrink_passes_applied: prev.shrink_passes_applied.saturating_add(1),
        }
    } else {
        ShrinkProvenance {
            root_action_count: input_trace.actions.len(),
            root_failing_step: input_trace.failing_step,
            root_generation: input_trace.generation.clone(),
            parent_action_count: input_trace.actions.len(),
            shrunk_action_count,
            invocation_replays_used,
            total_replays_used: invocation_replays_used,
            shrink_passes_applied: 1,
        }
    }
}

fn extract_infrastructure_error(run: &TraceArtifact) -> PhaseAdapterError {
    if let Some(setup_err) = &run.setup_error {
        return setup_err.clone();
    }
    if let Some(step_err) = run.steps.last().and_then(|s| s.adapter_error.clone()) {
        return step_err;
    }
    PhaseAdapterError {
        phase: ExecutionPhase::Preflight,
        error: AdapterError::DaemonUnreachable {
            command: "multipass version --format=json".to_string(),
            stderr: "trace reported InfrastructureError without recorded PhaseAdapterError"
                .to_string(),
        },
    }
}

fn state_before_step(steps: &[AnnotatedStep], target_idx: usize) -> MultipassState {
    let mut state = MultipassState::new();
    for step in steps.iter().take(target_idx) {
        state = predict(&state, &step.action).next_state;
    }
    state
}

fn collect_distinct_vms_in_order(steps: &[AnnotatedStep]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    let mut push_vm = |vm: &str| {
        if seen.insert(vm.to_string()) {
            ordered.push(vm.to_string());
        }
    };

    for step in steps {
        step.action.visit_identifiers(&mut push_vm, &mut |_| {});
    }
    ordered
}

fn strip_vm_from_steps(steps: &[AnnotatedStep], target_vm: &str) -> (Vec<AnnotatedStep>, bool) {
    let mut out = Vec::with_capacity(steps.len());
    let mut changed = false;

    for step in steps {
        if let Some(updated_action) = step.action.without_vm(target_vm) {
            changed |= updated_action != step.action;
            out.push(AnnotatedStep {
                action: updated_action,
                expected_outcome: step.expected_outcome,
            });
        } else {
            changed = true;
        }
    }

    (out, changed)
}

fn resolve_canonical_vm(
    vm: &str,
    vm_map: &mut BTreeMap<String, String>,
    auto_clone_bindings: &BTreeMap<String, (String, usize)>,
    next_idx: &mut usize,
    visiting: &mut HashSet<String>,
) -> String {
    if let Some(existing) = vm_map.get(vm) {
        return existing.clone();
    }
    if !is_valid_hostname(vm) {
        vm_map.insert(vm.to_string(), vm.to_string());
        return vm.to_string();
    }
    if let Some((source, clone_num)) = auto_clone_bindings.get(vm)
        && visiting.insert(vm.to_string())
    {
        let mapped_source =
            resolve_canonical_vm(source, vm_map, auto_clone_bindings, next_idx, visiting);
        visiting.remove(vm);
        let mapped = format!("{mapped_source}-clone{clone_num}");
        vm_map.insert(vm.to_string(), mapped.clone());
        return mapped;
    }
    loop {
        let candidate = format!("pbt-vm{}", *next_idx);
        *next_idx += 1;
        if !vm_map.values().any(|v| v == &candidate) {
            vm_map.insert(vm.to_string(), candidate.clone());
            return candidate;
        }
    }
}

fn build_canonical_rename_candidate(steps: &[AnnotatedStep]) -> Option<Vec<AnnotatedStep>> {
    // 1. Replay the original walk to bind every implicit auto-clone destination
    //    (both succeeding clones and rejected auto-name collisions) to `(source, clone_count + 1)`.
    let mut orig_state = MultipassState::new();
    let mut auto_clone_bindings: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for step in steps {
        if let MultipassAction::Clone { source, name: None } = &step.action
            && let Some(src_vm) = orig_state.vms.get(source)
            && src_vm.lifecycle == LifecycleState::Stopped
        {
            let clone_num = src_vm.clone_count + 1;
            let auto_dest = format!("{source}-clone{clone_num}");
            auto_clone_bindings
                .entry(auto_dest)
                .or_insert_with(|| (source.clone(), clone_num));
        }
        orig_state = predict(&orig_state, &step.action).next_state;
    }

    // 2. Assign canonical names in first-appearance order while preserving auto-clone bindings
    //    and invalid hostnames verbatim.
    let mut vm_map: BTreeMap<String, String> = BTreeMap::new();
    let mut snap_map: BTreeMap<String, String> = BTreeMap::new();
    let mut next_vm_idx = 1usize;
    let mut visiting = HashSet::new();

    for step in steps {
        step.action.visit_identifiers(
            &mut |vm| {
                resolve_canonical_vm(
                    vm,
                    &mut vm_map,
                    &auto_clone_bindings,
                    &mut next_vm_idx,
                    &mut visiting,
                );
            },
            &mut |snap| {
                if !is_auto_snapshot_name(snap) && !snap_map.contains_key(snap) {
                    let next_idx = snap_map.len() + 1;
                    snap_map.insert(snap.to_string(), format!("s{next_idx}"));
                }
            },
        );
    }

    let mut changed = false;
    let mut renamed = Vec::with_capacity(steps.len());

    for step in steps {
        let new_action = step
            .action
            .map_identifiers(&mut |vm| vm_map[vm].clone(), &mut |snap| {
                snap_map
                    .get(snap)
                    .cloned()
                    .unwrap_or_else(|| snap.to_string())
            });
        changed |= new_action != step.action;
        renamed.push(AnnotatedStep {
            action: new_action,
            expected_outcome: step.expected_outcome,
        });
    }

    changed.then_some(renamed)
}
