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

use multipass_pbt::adapter::{
    CliConfig, LiveCommandOutput, MultipassAdapter, MultipassCliAdapter, SimulatedAdapter,
    SimulatorFault,
};
use multipass_pbt::model::{ModelConfig, MultipassAction, MultipassState, predict};
use multipass_pbt::runner::{
    CleanupPolicy, RunControl, RunProgressEvent, RunnerOptions, TestRunner,
};
use multipass_pbt::shrink::{
    ShrinkConfig, ShrinkOutcome, ShrinkProgressEvent, ShrinkSummary, Shrinker,
};
use multipass_pbt::trace::{
    ExecutionPhase, GenerationMetadata, PhaseAdapterError, TraceArtifact, TraceStatus,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

pub type RepaintHook = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FaultSelection {
    /// Use `trace.environment.simulator_fault` (defaults to clean simulator if none recorded).
    #[default]
    Recorded,
    /// Explicitly run against a clean simulator (`None`), overriding any recorded fault.
    NoFault,
    /// Explicitly inject the chosen `SimulatorFault`.
    Specific(SimulatorFault),
}

impl FaultSelection {
    pub fn resolve(self, trace: &TraceArtifact) -> Option<SimulatorFault> {
        match self {
            Self::Recorded => trace
                .environment
                .as_ref()
                .and_then(|env| env.simulator_fault),
            Self::NoFault => None,
            Self::Specific(f) => Some(f),
        }
    }

    pub fn describe(self, trace: &TraceArtifact) -> String {
        match self {
            Self::Recorded => match trace
                .environment
                .as_ref()
                .and_then(|env| env.simulator_fault)
            {
                Some(f) => format!("Recorded ({})", f.cli_name()),
                None => "Recorded (none)".to_string(),
            },
            Self::NoFault => "No fault (clean simulator)".to_string(),
            Self::Specific(f) => format!("Override ({})", f.cli_name()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecutionMode {
    #[default]
    RunOnce,
    RepeatNTimes {
        count: usize,
    },
}

impl ExecutionMode {
    pub fn cycles(self) -> usize {
        match self {
            Self::RunOnce => 1,
            Self::RepeatNTimes { count } => count.max(1),
        }
    }

    pub fn describe(self) -> String {
        match self {
            Self::RunOnce => "Run Once".to_string(),
            Self::RepeatNTimes { count } => format!("Repeat {}x", count.max(1)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnFailurePolicy {
    #[default]
    StopSession,
    ContinueNext,
}

#[derive(Debug, Clone)]
pub struct ExecutablePlanItem {
    pub name: String,
    pub config: ModelConfig,
    pub actions: Vec<MultipassAction>,
    pub generation: Option<GenerationMetadata>,
}

/// One-time confirmation bound to the exact binary, operation digest, and budget.
/// Preferences alone can never produce this token; it is only created when the user
/// explicitly confirms the modal showing `"This operation deletes all Multipass instances."`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveCliConfirmation {
    pub multipass_bin: String,
    pub operation_summary: String,
    pub budget_summary: String,
    pub operation_digest: u64,
}

impl LiveCliConfirmation {
    pub const DESTRUCTIVE_WARNING: &'static str = "This operation deletes all Multipass instances.";

    pub fn compute_digest(
        multipass_bin: &str,
        operation_summary: &str,
        budget_summary: &str,
    ) -> u64 {
        let mut h = DefaultHasher::new();
        multipass_bin.hash(&mut h);
        operation_summary.hash(&mut h);
        budget_summary.hash(&mut h);
        h.finish()
    }

    pub fn confirm(
        multipass_bin: impl Into<String>,
        operation_summary: impl Into<String>,
        budget_summary: impl Into<String>,
    ) -> Self {
        let multipass_bin = multipass_bin.into();
        let operation_summary = operation_summary.into();
        let budget_summary = budget_summary.into();
        let operation_digest =
            Self::compute_digest(&multipass_bin, &operation_summary, &budget_summary);
        Self {
            multipass_bin,
            operation_summary,
            budget_summary,
            operation_digest,
        }
    }

    pub fn matches(
        &self,
        multipass_bin: &str,
        operation_summary: &str,
        budget_summary: &str,
    ) -> bool {
        self.multipass_bin == multipass_bin
            && self.operation_summary == operation_summary
            && self.budget_summary == budget_summary
            && self.operation_digest
                == Self::compute_digest(multipass_bin, operation_summary, budget_summary)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    ReplaySimulator,
    ShrinkSimulator,
    PlanSimulator,
    ReplayLiveCli,
    ShrinkLiveCli,
    PlanLiveCli,
}

impl JobKind {
    pub fn is_live_cli(self) -> bool {
        matches!(
            self,
            Self::ReplayLiveCli | Self::ShrinkLiveCli | Self::PlanLiveCli
        )
    }

    pub fn is_shrink(self) -> bool {
        matches!(self, Self::ShrinkSimulator | Self::ShrinkLiveCli)
    }
}

#[derive(Debug, Clone)]
pub enum WorkerCommand {
    ReplayInSimulator {
        trace: Arc<TraceArtifact>,
        fault_selection: FaultSelection,
        cleanup_policy: CleanupPolicy,
        pacing_delay_ms: u64,
    },
    ShrinkInSimulator {
        trace: Arc<TraceArtifact>,
        fault_selection: FaultSelection,
        shrink_config: ShrinkConfig,
    },
    RunPlanInSimulator {
        tests: Vec<ExecutablePlanItem>,
        mode: ExecutionMode,
        on_failure: OnFailurePolicy,
        fault: Option<SimulatorFault>,
        cleanup_policy: CleanupPolicy,
        pacing_delay_ms: u64,
    },
    ReplayInLiveCli {
        trace: Arc<TraceArtifact>,
        cli_config: CliConfig,
        cleanup_policy: CleanupPolicy,
        confirmation: LiveCliConfirmation,
    },
    ShrinkInLiveCli {
        trace: Arc<TraceArtifact>,
        cli_config: CliConfig,
        shrink_config: ShrinkConfig,
        confirmation: LiveCliConfirmation,
    },
    RunPlanInLiveCli {
        tests: Vec<ExecutablePlanItem>,
        mode: ExecutionMode,
        on_failure: OnFailurePolicy,
        cli_config: CliConfig,
        cleanup_policy: CleanupPolicy,
        confirmation: LiveCliConfirmation,
    },
}

impl WorkerCommand {
    pub fn kind(&self) -> JobKind {
        match self {
            Self::ReplayInSimulator { .. } => JobKind::ReplaySimulator,
            Self::ShrinkInSimulator { .. } => JobKind::ShrinkSimulator,
            Self::RunPlanInSimulator { .. } => JobKind::PlanSimulator,
            Self::ReplayInLiveCli { .. } => JobKind::ReplayLiveCli,
            Self::ShrinkInLiveCli { .. } => JobKind::ShrinkLiveCli,
            Self::RunPlanInLiveCli { .. } => JobKind::PlanLiveCli,
        }
    }
}

/// Coalesced in-flight progress snapshot (overwritten in place; O(1) memory even if UI stalls).
#[derive(Debug, Clone)]
pub struct LiveProgress {
    pub job_id: u64,
    pub kind: JobKind,
    pub phase_label: String,
    pub detail: String,
    pub completed_units: usize,
    pub total_units: usize,
    pub current_test_name: Option<String>,
    pub current_cycle: Option<usize>,
    pub total_cycles: Option<usize>,
    pub best_shrink_len: Option<usize>,
    pub live_predicted_state: Option<MultipassState>,
    pub observation_status: Option<String>,
    pub preview_step_index: Option<usize>,
    pub paused: bool,
    pub stop_requested: bool,
}

#[derive(Debug, Clone)]
pub enum ShrinkJobResult {
    Minimized {
        trace: Arc<TraceArtifact>,
        summary: ShrinkSummary,
    },
    BaselineNotReproducible {
        last_attempt: Arc<TraceArtifact>,
        summary: ShrinkSummary,
    },
    AbortedWithoutIncumbent {
        last_attempt: Arc<TraceArtifact>,
        error: PhaseAdapterError,
        summary: ShrinkSummary,
    },
    CancelledBeforeBaseline {
        summary: ShrinkSummary,
    },
}

#[derive(Debug, Clone)]
pub enum WorkerTerminalEvent {
    ReplayFinished {
        job_id: u64,
        resolved_fault: Option<SimulatorFault>,
        trace: Arc<TraceArtifact>,
        expected_signature_matched: Option<bool>,
    },
    ShrinkFinished {
        job_id: u64,
        resolved_fault: Option<SimulatorFault>,
        result: Box<ShrinkJobResult>,
    },
    PlanRunFinished {
        job_id: u64,
        test_name: String,
        cycle: usize,
        trace: Arc<TraceArtifact>,
    },
    PlanSessionCompleted {
        job_id: u64,
        runs_executed: usize,
        stopped_by_user: bool,
        stopped_by_failure: bool,
    },
    JobError {
        job_id: u64,
        kind: JobKind,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerSubmitError {
    Busy,
    Disconnected,
    InvalidConfirmation,
}

impl std::fmt::Display for WorkerSubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => f.write_str("another job is already running"),
            Self::Disconnected => f.write_str("background worker thread is no longer running"),
            Self::InvalidConfirmation => {
                f.write_str("live-CLI confirmation does not match binary, operation, or budget")
            }
        }
    }
}

impl std::error::Error for WorkerSubmitError {}

struct JobSlotGuard {
    active: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<LiveProgress>>>,
    live_output: Arc<Mutex<LiveCommandOutput>>,
    repaint: RepaintHook,
    released: bool,
}

impl JobSlotGuard {
    fn release(&mut self) {
        if !self.released {
            self.released = true;
            if let Ok(mut guard) = self.progress.lock() {
                *guard = None;
            }
            if let Ok(mut out) = self.live_output.lock() {
                out.clear();
            }
            self.active.store(false, Ordering::Release);
            (self.repaint)();
        }
    }
}

impl Drop for JobSlotGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// `egui`-free background worker owning adapter execution with:
/// - submission-time single-flight job-slot reservation (`Err(WorkerSubmitError::Busy)`),
/// - bound live-CLI confirmation verification at submission,
/// - coalesced O(1) live progress snapshots,
/// - reliable terminal event delivery, and
/// - safe-boundary pause/stop flags.
pub struct StudioWorker {
    cmd_tx: Option<mpsc::Sender<(u64, WorkerCommand)>>,
    term_rx: mpsc::Receiver<WorkerTerminalEvent>,
    active: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
    pause_flag: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<LiveProgress>>>,
    live_output: Arc<Mutex<LiveCommandOutput>>,
    next_job_id: AtomicU64,
    repaint: RepaintHook,
    join_handle: Option<JoinHandle<()>>,
}

impl StudioWorker {
    pub fn spawn(repaint: RepaintHook) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<(u64, WorkerCommand)>();
        let (term_tx, term_rx) = mpsc::channel::<WorkerTerminalEvent>();
        let active = Arc::new(AtomicBool::new(false));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let pause_flag = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(None));
        let live_output = Arc::new(Mutex::new(LiveCommandOutput::new()));

        let w_active = Arc::clone(&active);
        let w_cancel = Arc::clone(&cancel_flag);
        let w_pause = Arc::clone(&pause_flag);
        let w_progress = Arc::clone(&progress);
        let w_live_output = Arc::clone(&live_output);
        let w_repaint = Arc::clone(&repaint);

        let join_handle = thread::Builder::new()
            .name("pbt-studio-worker".to_string())
            .spawn(move || {
                while let Ok((job_id, cmd)) = cmd_rx.recv() {
                    if let Ok(mut out) = w_live_output.lock() {
                        out.clear();
                    }
                    let mut slot_guard = JobSlotGuard {
                        active: Arc::clone(&w_active),
                        progress: Arc::clone(&w_progress),
                        live_output: Arc::clone(&w_live_output),
                        repaint: Arc::clone(&w_repaint),
                        released: false,
                    };
                    let kind = cmd.kind();
                    let final_event = match cmd {
                        WorkerCommand::ReplayInSimulator {
                            trace,
                            fault_selection,
                            cleanup_policy,
                            pacing_delay_ms,
                        } => {
                            let resolved_fault = fault_selection.resolve(&trace);
                            let mut sim = SimulatedAdapter::new(resolved_fault);
                            run_replay_job(
                                job_id,
                                kind,
                                &mut sim,
                                resolved_fault,
                                &trace,
                                cleanup_policy,
                                pacing_delay_ms,
                                &w_cancel,
                                &w_pause,
                                &w_progress,
                                None,
                                &w_repaint,
                            )
                        }
                        WorkerCommand::ReplayInLiveCli {
                            trace,
                            cli_config,
                            cleanup_policy,
                            ..
                        } => {
                            let mut cli = MultipassCliAdapter::new(cli_config)
                                .with_live_output(Arc::clone(&w_live_output));
                            run_replay_job(
                                job_id,
                                kind,
                                &mut cli,
                                None,
                                &trace,
                                cleanup_policy,
                                0,
                                &w_cancel,
                                &w_pause,
                                &w_progress,
                                Some(&w_live_output),
                                &w_repaint,
                            )
                        }
                        WorkerCommand::ShrinkInSimulator {
                            trace,
                            fault_selection,
                            shrink_config,
                        } => {
                            let resolved_fault = fault_selection.resolve(&trace);
                            let mut sim = SimulatedAdapter::new(resolved_fault);
                            run_shrink_job(
                                job_id,
                                kind,
                                &mut sim,
                                resolved_fault,
                                &trace,
                                &shrink_config,
                                &w_cancel,
                                &w_pause,
                                &w_progress,
                                &w_repaint,
                            )
                        }
                        WorkerCommand::ShrinkInLiveCli {
                            trace,
                            cli_config,
                            shrink_config,
                            ..
                        } => {
                            // Explicitly disable live output preview during Shrinker replays.
                            let mut cli = MultipassCliAdapter::new(cli_config);
                            run_shrink_job(
                                job_id,
                                kind,
                                &mut cli,
                                None,
                                &trace,
                                &shrink_config,
                                &w_cancel,
                                &w_pause,
                                &w_progress,
                                &w_repaint,
                            )
                        }
                        WorkerCommand::RunPlanInSimulator {
                            tests,
                            mode,
                            on_failure,
                            fault,
                            cleanup_policy,
                            pacing_delay_ms,
                        } => {
                            let mut sim = SimulatedAdapter::new(fault);
                            run_plan_job(
                                job_id,
                                kind,
                                &mut sim,
                                &tests,
                                mode,
                                on_failure,
                                cleanup_policy,
                                pacing_delay_ms,
                                &w_cancel,
                                &w_pause,
                                &w_progress,
                                None,
                                &w_repaint,
                                &term_tx,
                            )
                        }
                        WorkerCommand::RunPlanInLiveCli {
                            tests,
                            mode,
                            on_failure,
                            cli_config,
                            cleanup_policy,
                            ..
                        } => {
                            let mut cli = MultipassCliAdapter::new(cli_config)
                                .with_live_output(Arc::clone(&w_live_output));
                            run_plan_job(
                                job_id,
                                kind,
                                &mut cli,
                                &tests,
                                mode,
                                on_failure,
                                cleanup_policy,
                                0,
                                &w_cancel,
                                &w_pause,
                                &w_progress,
                                Some(&w_live_output),
                                &w_repaint,
                                &term_tx,
                            )
                        }
                    };
                    // Release the job slot BEFORE sending the terminal event so callers that
                    // submit a follow-up job immediately upon receiving it never race with `Busy`.
                    slot_guard.release();
                    let _ = term_tx.send(final_event);
                }
            })
            .expect("spawn pbt-studio-worker thread");

        Self {
            cmd_tx: Some(cmd_tx),
            term_rx,
            active,
            cancel_flag,
            pause_flag,
            progress,
            live_output,
            next_job_id: AtomicU64::new(1),
            repaint,
            join_handle: Some(join_handle),
        }
    }

    /// Reserves the single active job slot atomically at submission time.
    /// Returns `Err(WorkerSubmitError::Busy)` immediately if another job is running; never queues.
    pub fn submit(&self, cmd: WorkerCommand) -> Result<u64, WorkerSubmitError> {
        if !validate_live_confirmation(&cmd) {
            return Err(WorkerSubmitError::InvalidConfirmation);
        }

        if self
            .active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(WorkerSubmitError::Busy);
        }

        self.cancel_flag.store(false, Ordering::Release);
        self.pause_flag.store(false, Ordering::Release);

        let job_id = self.next_job_id.fetch_add(1, Ordering::Relaxed);
        let Some(tx) = &self.cmd_tx else {
            self.active.store(false, Ordering::Release);
            return Err(WorkerSubmitError::Disconnected);
        };
        if tx.send((job_id, cmd)).is_err() {
            self.active.store(false, Ordering::Release);
            return Err(WorkerSubmitError::Disconnected);
        }
        (self.repaint)();
        Ok(job_id)
    }

    pub fn is_busy(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn is_paused(&self) -> bool {
        self.pause_flag.load(Ordering::Relaxed)
    }

    pub fn is_stop_requested(&self) -> bool {
        self.cancel_flag.load(Ordering::Relaxed)
    }

    pub fn live_output_snapshot(&self) -> (String, String) {
        self.live_output
            .lock()
            .map(|guard| guard.snapshot())
            .unwrap_or_default()
    }

    pub fn request_pause(&self) {
        self.pause_flag.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = self.progress.lock()
            && let Some(p) = guard.as_mut()
        {
            p.paused = true;
        }
        (self.repaint)();
    }

    pub fn request_resume(&self) {
        self.pause_flag.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.progress.lock()
            && let Some(p) = guard.as_mut()
        {
            p.paused = false;
        }
        (self.repaint)();
    }

    pub fn request_stop(&self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        self.pause_flag.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.progress.lock()
            && let Some(p) = guard.as_mut()
        {
            p.stop_requested = true;
            p.paused = false;
        }
        (self.repaint)();
    }

    pub fn latest_progress(&self) -> Option<LiveProgress> {
        self.progress.lock().ok().and_then(|g| g.clone())
    }

    pub fn drain_terminal_events(&self) -> Vec<WorkerTerminalEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.term_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    pub fn recv_terminal_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Option<WorkerTerminalEvent> {
        self.term_rx.recv_timeout(timeout).ok()
    }
}

impl Drop for StudioWorker {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        self.pause_flag.store(false, Ordering::Relaxed);
        self.cmd_tx.take();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

fn validate_live_confirmation(cmd: &WorkerCommand) -> bool {
    match cmd {
        WorkerCommand::ReplayInLiveCli {
            cli_config,
            confirmation,
            ..
        }
        | WorkerCommand::ShrinkInLiveCli {
            cli_config,
            confirmation,
            ..
        }
        | WorkerCommand::RunPlanInLiveCli {
            cli_config,
            confirmation,
            ..
        } => {
            !confirmation.multipass_bin.trim().is_empty()
                && confirmation.multipass_bin == cli_config.multipass_bin
                && confirmation.operation_digest
                    == LiveCliConfirmation::compute_digest(
                        &confirmation.multipass_bin,
                        &confirmation.operation_summary,
                        &confirmation.budget_summary,
                    )
        }
        _ => true,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_replay_job<A: MultipassAdapter>(
    job_id: u64,
    kind: JobKind,
    adapter: &mut A,
    resolved_fault: Option<SimulatorFault>,
    trace: &TraceArtifact,
    cleanup_policy: CleanupPolicy,
    pacing_delay_ms: u64,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    progress: &Arc<Mutex<Option<LiveProgress>>>,
    live_output: Option<&Arc<Mutex<LiveCommandOutput>>>,
    repaint: &RepaintHook,
) -> WorkerTerminalEvent {
    let mut live_state = MultipassState::new();
    let mut current_preview_step: Option<usize> = None;
    set_progress(
        progress,
        repaint,
        LiveProgress {
            job_id,
            kind,
            phase_label: "Starting replay".to_string(),
            detail: format!(
                "Fault: {}",
                resolved_fault.map(|f| f.cli_name()).unwrap_or("none")
            ),
            completed_units: 0,
            total_units: trace.actions.len(),
            current_test_name: None,
            current_cycle: None,
            total_cycles: None,
            best_shrink_len: None,
            live_predicted_state: Some(live_state.clone()),
            observation_status: None,
            preview_step_index: None,
            paused: pause.load(Ordering::Relaxed),
            stop_requested: cancel.load(Ordering::Relaxed),
        },
    );

    let options = RunnerOptions {
        cleanup_policy,
        generation: trace.generation.clone(),
    };
    let control = RunControl {
        cancel: Some(cancel),
        pause: Some(pause),
        pacing_delay_ms,
    };
    let result = TestRunner::run_actions_with_hooks(
        adapter,
        &trace.config,
        &trace.actions,
        &options,
        control,
        &mut |ev| {
            let (phase_label, detail, completed, total, obs_status) = match ev {
                RunProgressEvent::PhaseStarted(ExecutionPhase::StepObservation) => (
                    phase_name(ExecutionPhase::StepObservation).to_string(),
                    "Collecting post-step observation".to_string(),
                    current_preview_step.unwrap_or(0),
                    trace.actions.len(),
                    Some(match current_preview_step {
                        Some(idx) => format!("Observing state after step #{idx}..."),
                        None => "Observing state...".to_string(),
                    }),
                ),
                RunProgressEvent::PhaseStarted(phase) => {
                    if let Some(sink) = live_output
                        && let Ok(mut out) = sink.lock()
                    {
                        out.clear();
                    }
                    current_preview_step = None;
                    (
                        phase_name(phase).to_string(),
                        format!("Running {phase}"),
                        0,
                        trace.actions.len(),
                        None,
                    )
                }
                RunProgressEvent::StepStarted {
                    index,
                    total_actions,
                    cli_args,
                    ..
                } => {
                    if let Some(sink) = live_output
                        && let Ok(mut out) = sink.lock()
                    {
                        out.clear();
                    }
                    current_preview_step = Some(index);
                    (
                        format!("Step #{index} / {total_actions}"),
                        format!("multipass {}", cli_args.join(" ")),
                        index,
                        total_actions,
                        None,
                    )
                }
                RunProgressEvent::StepCompleted {
                    index,
                    total_actions,
                    passed,
                    ..
                } => {
                    if let Some(act) = trace.actions.get(index) {
                        live_state = predict(&live_state, act).next_state;
                    }
                    current_preview_step = Some(index);
                    (
                        format!("Completed step #{index} / {total_actions}"),
                        if passed {
                            "Step passed".to_string()
                        } else {
                            "Step failed — stopping test".to_string()
                        },
                        index + 1,
                        total_actions,
                        Some(if passed {
                            format!("Step #{index} observation passed")
                        } else {
                            format!("Step #{index} observation failed")
                        }),
                    )
                }
            };
            set_progress(
                progress,
                repaint,
                LiveProgress {
                    job_id,
                    kind,
                    phase_label,
                    detail,
                    completed_units: completed,
                    total_units: total,
                    current_test_name: None,
                    current_cycle: None,
                    total_cycles: None,
                    best_shrink_len: None,
                    live_predicted_state: Some(live_state.clone()),
                    observation_status: obs_status,
                    preview_step_index: current_preview_step,
                    paused: pause.load(Ordering::Relaxed),
                    stop_requested: cancel.load(Ordering::Relaxed),
                },
            );
        },
    );

    match result {
        Ok(replayed) => {
            let matched = trace
                .failure_signature
                .as_ref()
                .map(|expected| replayed.failure_signature.as_ref() == Some(expected));
            WorkerTerminalEvent::ReplayFinished {
                job_id,
                resolved_fault,
                trace: Arc::new(replayed),
                expected_signature_matched: matched,
            }
        }
        Err(err) => WorkerTerminalEvent::JobError {
            job_id,
            kind,
            message: err.to_string(),
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn run_shrink_job<A: MultipassAdapter>(
    job_id: u64,
    kind: JobKind,
    adapter: &mut A,
    resolved_fault: Option<SimulatorFault>,
    trace: &TraceArtifact,
    shrink_config: &ShrinkConfig,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    progress: &Arc<Mutex<Option<LiveProgress>>>,
    repaint: &RepaintHook,
) -> WorkerTerminalEvent {
    set_progress(
        progress,
        repaint,
        LiveProgress {
            job_id,
            kind,
            phase_label: "Starting 5-pass shrinker".to_string(),
            detail: format!("Budget: {} replays", shrink_config.max_replays),
            completed_units: 0,
            total_units: shrink_config.max_replays,
            current_test_name: None,
            current_cycle: None,
            total_cycles: None,
            best_shrink_len: Some(trace.actions.len()),
            live_predicted_state: None,
            observation_status: None,
            preview_step_index: None,
            paused: pause.load(Ordering::Relaxed),
            stop_requested: cancel.load(Ordering::Relaxed),
        },
    );

    let res = Shrinker::shrink_trace_with_hooks(
        adapter,
        trace,
        shrink_config,
        Some(cancel),
        Some(pause),
        &mut |ev| match ev {
            ShrinkProgressEvent::ReplayStarted {
                pass_name,
                replay_index,
                max_replays,
                candidate_len,
                best_len,
            } => {
                set_progress(
                    progress,
                    repaint,
                    LiveProgress {
                        job_id,
                        kind,
                        phase_label: format!("Pass: {pass_name}"),
                        detail: format!(
                            "Replay {replay_index}/{max_replays} (testing {candidate_len} steps)"
                        ),
                        completed_units: replay_index,
                        total_units: max_replays,
                        current_test_name: None,
                        current_cycle: None,
                        total_cycles: None,
                        best_shrink_len: best_len,
                        live_predicted_state: None,
                        observation_status: None,
                        preview_step_index: None,
                        paused: pause.load(Ordering::Relaxed),
                        stop_requested: cancel.load(Ordering::Relaxed),
                    },
                );
            }
            ShrinkProgressEvent::ReductionAccepted {
                pass_name,
                new_len,
                replays_used,
                max_replays,
            } => {
                set_progress(
                    progress,
                    repaint,
                    LiveProgress {
                        job_id,
                        kind,
                        phase_label: format!("Pass: {pass_name}"),
                        detail: format!(
                            "Reduced to {new_len} steps ({replays_used}/{max_replays} replays)"
                        ),
                        completed_units: replays_used,
                        total_units: max_replays,
                        current_test_name: None,
                        current_cycle: None,
                        total_cycles: None,
                        best_shrink_len: Some(new_len),
                        live_predicted_state: None,
                        observation_status: None,
                        preview_step_index: None,
                        paused: pause.load(Ordering::Relaxed),
                        stop_requested: cancel.load(Ordering::Relaxed),
                    },
                );
            }
        },
    );

    match res {
        Ok(outcome) => {
            let job_result = match outcome {
                ShrinkOutcome::Minimized { trace, summary } => ShrinkJobResult::Minimized {
                    trace: Arc::new(trace),
                    summary,
                },
                ShrinkOutcome::BaselineNotReproducible {
                    last_attempt,
                    summary,
                } => ShrinkJobResult::BaselineNotReproducible {
                    last_attempt: Arc::new(last_attempt),
                    summary,
                },
                ShrinkOutcome::AbortedWithoutIncumbent {
                    last_attempt,
                    error,
                    summary,
                } => ShrinkJobResult::AbortedWithoutIncumbent {
                    last_attempt: Arc::new(last_attempt),
                    error,
                    summary,
                },
                ShrinkOutcome::CancelledBeforeBaseline { summary } => {
                    ShrinkJobResult::CancelledBeforeBaseline { summary }
                }
            };
            WorkerTerminalEvent::ShrinkFinished {
                job_id,
                resolved_fault,
                result: Box::new(job_result),
            }
        }
        Err(err) => WorkerTerminalEvent::JobError {
            job_id,
            kind,
            message: err.to_string(),
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn run_plan_job<A: MultipassAdapter>(
    job_id: u64,
    kind: JobKind,
    adapter: &mut A,
    tests: &[ExecutablePlanItem],
    mode: ExecutionMode,
    on_failure: OnFailurePolicy,
    cleanup_policy: CleanupPolicy,
    pacing_delay_ms: u64,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    progress: &Arc<Mutex<Option<LiveProgress>>>,
    live_output: Option<&Arc<Mutex<LiveCommandOutput>>>,
    repaint: &RepaintHook,
    term_tx: &mpsc::Sender<WorkerTerminalEvent>,
) -> WorkerTerminalEvent {
    let total_cycles = mode.cycles();
    let mut runs_executed = 0usize;
    let mut stopped_by_user = false;
    let mut stopped_by_failure = false;

    'outer: for cycle in 1..=total_cycles {
        for test in tests {
            while !cancel.load(Ordering::Relaxed) && pause.load(Ordering::Relaxed) {
                thread::sleep(std::time::Duration::from_millis(25));
            }
            if cancel.load(Ordering::Relaxed) {
                stopped_by_user = true;
                break 'outer;
            }

            if let Some(sink) = live_output
                && let Ok(mut out) = sink.lock()
            {
                out.clear();
            }
            let mut live_state = MultipassState::new();
            let mut current_preview_step: Option<usize> = None;
            let options = RunnerOptions {
                cleanup_policy,
                generation: test.generation.clone(),
            };
            let control = RunControl {
                cancel: Some(cancel),
                pause: Some(pause),
                pacing_delay_ms,
            };

            let res = TestRunner::run_actions_with_hooks(
                adapter,
                &test.config,
                &test.actions,
                &options,
                control,
                &mut |ev| {
                    let (phase_label, detail, completed, total, obs_status) = match ev {
                        RunProgressEvent::PhaseStarted(ExecutionPhase::StepObservation) => (
                            phase_name(ExecutionPhase::StepObservation).to_string(),
                            "Collecting post-step observation".to_string(),
                            current_preview_step.unwrap_or(0),
                            test.actions.len(),
                            Some(match current_preview_step {
                                Some(idx) => format!("Observing state after step #{idx}..."),
                                None => "Observing state...".to_string(),
                            }),
                        ),
                        RunProgressEvent::PhaseStarted(phase) => {
                            if let Some(sink) = live_output
                                && let Ok(mut out) = sink.lock()
                            {
                                out.clear();
                            }
                            current_preview_step = None;
                            (
                                phase_name(phase).to_string(),
                                format!("Running {phase}"),
                                0,
                                test.actions.len(),
                                None,
                            )
                        }
                        RunProgressEvent::StepStarted {
                            index,
                            total_actions,
                            cli_args,
                            ..
                        } => {
                            if let Some(sink) = live_output
                                && let Ok(mut out) = sink.lock()
                            {
                                out.clear();
                            }
                            current_preview_step = Some(index);
                            (
                                format!("Step #{index} / {total_actions}"),
                                format!("multipass {}", cli_args.join(" ")),
                                index,
                                total_actions,
                                None,
                            )
                        }
                        RunProgressEvent::StepCompleted {
                            index,
                            total_actions,
                            passed,
                            ..
                        } => {
                            if let Some(act) = test.actions.get(index) {
                                live_state = predict(&live_state, act).next_state;
                            }
                            current_preview_step = Some(index);
                            (
                                format!("Completed step #{index} / {total_actions}"),
                                if passed {
                                    "Step passed".to_string()
                                } else {
                                    "Step failed — stopping test".to_string()
                                },
                                index + 1,
                                total_actions,
                                Some(if passed {
                                    format!("Step #{index} observation passed")
                                } else {
                                    format!("Step #{index} observation failed")
                                }),
                            )
                        }
                    };
                    set_progress(
                        progress,
                        repaint,
                        LiveProgress {
                            job_id,
                            kind,
                            phase_label,
                            detail,
                            completed_units: completed,
                            total_units: total,
                            current_test_name: Some(test.name.clone()),
                            current_cycle: Some(cycle),
                            total_cycles: Some(total_cycles),
                            best_shrink_len: None,
                            live_predicted_state: Some(live_state.clone()),
                            observation_status: obs_status,
                            preview_step_index: current_preview_step,
                            paused: pause.load(Ordering::Relaxed),
                            stop_requested: cancel.load(Ordering::Relaxed),
                        },
                    );
                },
            );

            match res {
                Ok(executed) => {
                    runs_executed += 1;
                    let status = executed.status;
                    let _ = term_tx.send(WorkerTerminalEvent::PlanRunFinished {
                        job_id,
                        test_name: test.name.clone(),
                        cycle,
                        trace: Arc::new(executed),
                    });

                    if status == TraceStatus::Cancelled {
                        stopped_by_user = true;
                        break 'outer;
                    }
                    if matches!(
                        status,
                        TraceStatus::Failed | TraceStatus::InfrastructureError
                    ) && on_failure == OnFailurePolicy::StopSession
                    {
                        stopped_by_failure = true;
                        break 'outer;
                    }
                }
                Err(err) => {
                    let _ = term_tx.send(WorkerTerminalEvent::JobError {
                        job_id,
                        kind,
                        message: format!("test `{}` invalid: {err}", test.name),
                    });
                    break 'outer;
                }
            }
        }
    }

    WorkerTerminalEvent::PlanSessionCompleted {
        job_id,
        runs_executed,
        stopped_by_user,
        stopped_by_failure,
    }
}

fn set_progress(
    slot: &Arc<Mutex<Option<LiveProgress>>>,
    repaint: &RepaintHook,
    progress: LiveProgress,
) {
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(progress);
    }
    (repaint)();
}

fn phase_name(phase: ExecutionPhase) -> &'static str {
    match phase {
        ExecutionPhase::Preflight => "Preflight",
        ExecutionPhase::InitialReset => "Initial reset",
        ExecutionPhase::StepMutation => "Executing command",
        ExecutionPhase::StepObservation => "Observing state",
    }
}
