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

use crate::adapter::MultipassAdapter;
use crate::model::{
    BootIdentityChecker, ExpectedOutcome, ModelConfig, MultipassAction, MultipassState,
    compare_observation, predict,
};
use crate::trace::{
    CleanupReport, ExecutedStepTrace, ExecutionPhase, FailureSignature, GenerationMetadata,
    MODEL_VERSION, PhaseAdapterError, TRACE_SCHEMA_VERSION, TraceArtifact, TraceStatus,
    TraceValidationError,
};
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CleanupPolicy {
    #[default]
    Always,
    OnSuccessOnly,
    Never,
}

impl FromStr for CleanupPolicy {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "always" => Ok(Self::Always),
            "on-success" => Ok(Self::OnSuccessOnly),
            "never" => Ok(Self::Never),
            other => Err(format!(
                "invalid cleanup policy '{other}' (expected one of: always, on-success, never)"
            )),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunnerOptions {
    pub cleanup_policy: CleanupPolicy,
    pub generation: Option<GenerationMetadata>,
}

/// Lightweight progress events emitted by `TestRunner::run_actions_with_hooks`.
#[derive(Debug, Clone)]
pub enum RunProgressEvent {
    PhaseStarted(ExecutionPhase),
    StepStarted {
        index: usize,
        total_actions: usize,
        action: MultipassAction,
        cli_args: Vec<String>,
        expected_outcome: ExpectedOutcome,
    },
    StepCompleted {
        index: usize,
        total_actions: usize,
        passed: bool,
        command_duration_ms: Option<u64>,
        step_duration_ms: u64,
    },
}

/// Safe-boundary pause/cancellation and optional visual pacing controls for `TestRunner`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunControl<'a> {
    pub cancel: Option<&'a AtomicBool>,
    pub pause: Option<&'a AtomicBool>,
    /// Optional visual pacing delay applied *between* steps (excluded from command and step timers).
    pub pacing_delay_ms: u64,
}

impl<'a> RunControl<'a> {
    fn is_cancelled(&self) -> bool {
        self.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
    }

    fn wait_while_paused(&self) -> bool {
        while !self.is_cancelled() && self.pause.is_some_and(|p| p.load(Ordering::Relaxed)) {
            thread::sleep(Duration::from_millis(25));
        }
        self.is_cancelled()
    }

    fn sleep_pacing(&self) -> bool {
        if self.pacing_delay_ms == 0 {
            return self.is_cancelled();
        }
        let deadline = Instant::now() + Duration::from_millis(self.pacing_delay_ms);
        while Instant::now() < deadline {
            if self.is_cancelled() {
                return true;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            thread::sleep(remaining.min(Duration::from_millis(25)));
        }
        self.is_cancelled()
    }
}

pub struct TestRunner;

impl TestRunner {
    /// Executes a concrete action slice against `adapter`, verifying every predicted outcome and
    /// observable projection, stopping on the first divergence or infrastructure error, and
    /// performing post-run cleanup according to `options.cleanup_policy`.
    pub fn run_actions<A: MultipassAdapter>(
        adapter: &mut A,
        config: &ModelConfig,
        actions: &[MultipassAction],
        options: &RunnerOptions,
    ) -> Result<TraceArtifact, TraceValidationError> {
        Self::run_actions_with_hooks(
            adapter,
            config,
            actions,
            options,
            RunControl::default(),
            &mut |_| {},
        )
    }

    /// Executes `actions` with lightweight progress callbacks and safe-boundary pause/stop control.
    ///
    /// Cancellation invariants:
    /// - Stopping **before** `InitialReset` performs **zero** `adapter.reset()` calls (even under
    ///   `CleanupPolicy::Always`) and returns `TraceStatus::Cancelled` with `cleanup: None`.
    /// - Stopping **after** `InitialReset` applies `options.cleanup_policy` (`Always` resets;
    ///   `OnSuccessOnly` and `Never` skip reset).
    /// - If an in-flight step completes with a real divergence (`Failed`) or `InfrastructureError`
    ///   while cancellation was requested mid-command, that real failure is retained rather than
    ///   overwritten with `Cancelled`.
    pub fn run_actions_with_hooks<A, F>(
        adapter: &mut A,
        config: &ModelConfig,
        actions: &[MultipassAction],
        options: &RunnerOptions,
        control: RunControl<'_>,
        on_event: &mut F,
    ) -> Result<TraceArtifact, TraceValidationError>
    where
        A: MultipassAdapter,
        F: FnMut(RunProgressEvent),
    {
        // 1. Validate configuration BEFORE touching the adapter or wiping any daemon state.
        TraceArtifact::validate_config(config)?;

        let run_start = Instant::now();
        let mut environment = adapter.configured_environment(config);

        if control.wait_while_paused() {
            return Ok(TraceArtifact {
                schema_version: TRACE_SCHEMA_VERSION,
                model_version: MODEL_VERSION.to_string(),
                config: config.clone(),
                generation: options.generation.clone(),
                shrunk_from: None,
                environment: Some(environment),
                actions: actions.to_vec(),
                status: TraceStatus::Cancelled,
                setup_error: None,
                failing_step: None,
                failure_signature: None,
                steps: Vec::new(),
                cleanup: None,
                total_duration_ms: run_start.elapsed().as_millis() as u64,
            });
        }

        // 2. Phase 1: Preflight (`environment_info`) — on error, skip `reset()` completely.
        on_event(RunProgressEvent::PhaseStarted(ExecutionPhase::Preflight));
        match adapter.environment_info(config) {
            Ok(live_env) => {
                environment = live_env;
            }
            Err(error) => {
                let sig = FailureSignature::from_adapter_error(ExecutionPhase::Preflight, &error);
                return Ok(TraceArtifact {
                    schema_version: TRACE_SCHEMA_VERSION,
                    model_version: MODEL_VERSION.to_string(),
                    config: config.clone(),
                    generation: options.generation.clone(),
                    shrunk_from: None,
                    environment: Some(environment),
                    actions: actions.to_vec(),
                    status: TraceStatus::InfrastructureError,
                    setup_error: Some(PhaseAdapterError {
                        phase: ExecutionPhase::Preflight,
                        error,
                    }),
                    failing_step: None,
                    failure_signature: Some(sig),
                    steps: Vec::new(),
                    cleanup: None,
                    total_duration_ms: run_start.elapsed().as_millis() as u64,
                });
            }
        }

        // Check cancellation BEFORE `InitialReset` so a pre-reset stop never wipes the daemon.
        if control.wait_while_paused() {
            return Ok(TraceArtifact {
                schema_version: TRACE_SCHEMA_VERSION,
                model_version: MODEL_VERSION.to_string(),
                config: config.clone(),
                generation: options.generation.clone(),
                shrunk_from: None,
                environment: Some(environment),
                actions: actions.to_vec(),
                status: TraceStatus::Cancelled,
                setup_error: None,
                failing_step: None,
                failure_signature: None,
                steps: Vec::new(),
                cleanup: None,
                total_duration_ms: run_start.elapsed().as_millis() as u64,
            });
        }

        // 3. Phase 2: InitialReset (`reset`) — wipes to s0 and verifies empty state.
        on_event(RunProgressEvent::PhaseStarted(ExecutionPhase::InitialReset));
        if let Err(error) = adapter.reset(config) {
            let sig = FailureSignature::from_adapter_error(ExecutionPhase::InitialReset, &error);
            return Ok(TraceArtifact {
                schema_version: TRACE_SCHEMA_VERSION,
                model_version: MODEL_VERSION.to_string(),
                config: config.clone(),
                generation: options.generation.clone(),
                shrunk_from: None,
                environment: Some(environment),
                actions: actions.to_vec(),
                status: TraceStatus::InfrastructureError,
                setup_error: Some(PhaseAdapterError {
                    phase: ExecutionPhase::InitialReset,
                    error,
                }),
                failing_step: None,
                failure_signature: Some(sig),
                steps: Vec::new(),
                cleanup: None,
                total_duration_ms: run_start.elapsed().as_millis() as u64,
            });
        }

        // 4. Phase 3: Step-by-step single-shot execution and full observation.
        let mut state = MultipassState::new();
        let mut boot_checker = BootIdentityChecker::new();
        let mut steps = Vec::with_capacity(actions.len());
        let mut status = TraceStatus::Passed;
        let mut failing_step = None;
        let mut failure_signature = None;

        for (index, action) in actions.iter().enumerate() {
            if index > 0 && control.sleep_pacing() {
                status = TraceStatus::Cancelled;
                break;
            }
            if control.wait_while_paused() {
                status = TraceStatus::Cancelled;
                break;
            }

            let prediction = predict(&state, action);
            let cli_args = action.to_cli_args(&config.pinned_image);

            on_event(RunProgressEvent::StepStarted {
                index,
                total_actions: actions.len(),
                action: action.clone(),
                cli_args: cli_args.clone(),
                expected_outcome: prediction.outcome,
            });

            // Measure full step time strictly around execute + observe + compare (no pacing/pause).
            let step_start = Instant::now();

            let receipt = match adapter.execute(action, config) {
                Ok(r) => r,
                Err(error) => {
                    let step_ms = step_start.elapsed().as_millis() as u64;
                    let sig =
                        FailureSignature::from_adapter_error(ExecutionPhase::StepMutation, &error);
                    steps.push(ExecutedStepTrace {
                        index,
                        action: action.clone(),
                        cli_args,
                        expected_outcome: prediction.outcome,
                        expected_state: prediction.next_state,
                        receipt: None,
                        observation: None,
                        stabilization_polls: Vec::new(),
                        mismatches: Vec::new(),
                        adapter_error: Some(PhaseAdapterError {
                            phase: ExecutionPhase::StepMutation,
                            error,
                        }),
                        passed: false,
                        observation_duration_ms: None,
                        step_duration_ms: Some(step_ms),
                    });
                    on_event(RunProgressEvent::StepCompleted {
                        index,
                        total_actions: actions.len(),
                        passed: false,
                        command_duration_ms: None,
                        step_duration_ms: step_ms,
                    });
                    status = TraceStatus::InfrastructureError;
                    failing_step = Some(index);
                    failure_signature = Some(sig);
                    break;
                }
            };

            let cmd_ms = receipt.duration_ms;

            on_event(RunProgressEvent::PhaseStarted(
                ExecutionPhase::StepObservation,
            ));
            let obs_bundle = match adapter.observe(&prediction.next_state, config) {
                Ok(b) => b,
                Err(error) => {
                    let step_ms = step_start.elapsed().as_millis() as u64;
                    let sig = FailureSignature::from_adapter_error(
                        ExecutionPhase::StepObservation,
                        &error,
                    );
                    steps.push(ExecutedStepTrace {
                        index,
                        action: action.clone(),
                        cli_args,
                        expected_outcome: prediction.outcome,
                        expected_state: prediction.next_state,
                        receipt: Some(receipt),
                        observation: None,
                        stabilization_polls: Vec::new(),
                        mismatches: Vec::new(),
                        adapter_error: Some(PhaseAdapterError {
                            phase: ExecutionPhase::StepObservation,
                            error,
                        }),
                        passed: false,
                        observation_duration_ms: None,
                        step_duration_ms: Some(step_ms),
                    });
                    on_event(RunProgressEvent::StepCompleted {
                        index,
                        total_actions: actions.len(),
                        passed: false,
                        command_duration_ms: Some(cmd_ms),
                        step_duration_ms: step_ms,
                    });
                    status = TraceStatus::InfrastructureError;
                    failing_step = Some(index);
                    failure_signature = Some(sig);
                    break;
                }
            };

            let obs_ms = obs_bundle.duration_ms;
            let outcome_ok = receipt.outcome.matches_expected(prediction.outcome);
            let mismatches = compare_observation(
                &prediction.next_state,
                config,
                &obs_bundle.raw,
                &mut boot_checker,
            );
            let passed = outcome_ok && mismatches.is_empty();
            let step_ms = step_start.elapsed().as_millis() as u64;

            if !passed {
                let sig = FailureSignature::from_divergence(
                    action.family(),
                    prediction.outcome,
                    &receipt.outcome,
                    &mismatches,
                );
                steps.push(ExecutedStepTrace {
                    index,
                    action: action.clone(),
                    cli_args,
                    expected_outcome: prediction.outcome,
                    expected_state: prediction.next_state,
                    receipt: Some(receipt),
                    observation: Some(obs_bundle.raw),
                    stabilization_polls: obs_bundle.stabilization_polls,
                    mismatches,
                    adapter_error: None,
                    passed: false,
                    observation_duration_ms: Some(obs_ms),
                    step_duration_ms: Some(step_ms),
                });
                on_event(RunProgressEvent::StepCompleted {
                    index,
                    total_actions: actions.len(),
                    passed: false,
                    command_duration_ms: Some(cmd_ms),
                    step_duration_ms: step_ms,
                });
                status = TraceStatus::Failed;
                failing_step = Some(index);
                failure_signature = Some(sig);
                break;
            }

            steps.push(ExecutedStepTrace {
                index,
                action: action.clone(),
                cli_args,
                expected_outcome: prediction.outcome,
                expected_state: prediction.next_state.clone(),
                receipt: Some(receipt),
                observation: Some(obs_bundle.raw),
                stabilization_polls: obs_bundle.stabilization_polls,
                mismatches: Vec::new(),
                adapter_error: None,
                passed: true,
                observation_duration_ms: Some(obs_ms),
                step_duration_ms: Some(step_ms),
            });
            on_event(RunProgressEvent::StepCompleted {
                index,
                total_actions: actions.len(),
                passed: true,
                command_duration_ms: Some(cmd_ms),
                step_duration_ms: step_ms,
            });
            state = prediction.next_state;
        }

        // 5. Post-run cleanup (recorded separately; never masks original `status` or `failure_signature`).
        let should_cleanup = match options.cleanup_policy {
            CleanupPolicy::Always => true,
            CleanupPolicy::OnSuccessOnly => status == TraceStatus::Passed,
            CleanupPolicy::Never => false,
        };

        let cleanup = if should_cleanup {
            let cleanup_start = Instant::now();
            match adapter.reset(config) {
                Ok(_) => Some(CleanupReport {
                    attempted: true,
                    succeeded: true,
                    duration_ms: cleanup_start.elapsed().as_millis() as u64,
                    error: None,
                }),
                Err(err) => Some(CleanupReport {
                    attempted: true,
                    succeeded: false,
                    duration_ms: cleanup_start.elapsed().as_millis() as u64,
                    error: Some(err.to_string()),
                }),
            }
        } else {
            Some(CleanupReport {
                attempted: false,
                succeeded: true,
                duration_ms: 0,
                error: None,
            })
        };

        Ok(TraceArtifact {
            schema_version: TRACE_SCHEMA_VERSION,
            model_version: MODEL_VERSION.to_string(),
            config: config.clone(),
            generation: options.generation.clone(),
            shrunk_from: None,
            environment: Some(environment),
            actions: actions.to_vec(),
            status,
            setup_error: None,
            failing_step,
            failure_signature,
            steps,
            cleanup,
            total_duration_ms: run_start.elapsed().as_millis() as u64,
        })
    }
}
