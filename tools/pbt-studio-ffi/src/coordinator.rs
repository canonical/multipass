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

use crate::api::{
    ActionPreviewDto, ActionSpecDto, ArtifactSummaryDto, CommandTimingRowDto, FaultSelectionDto,
    HistoryEntryDto, HistorySnapshotDto, JobProgressDto, JobTerminalDto, LifecycleVmDto,
    LiveConfirmDto, MismatchExplanationDto, ModelConfigDto, PlanSnapshotDto, PlanStepDto,
    PlannedTestDetailDto, PlannedTestSummaryDto, ReceiptDto, SchemaSuggestionDto,
    ShrinkPassStatDto, ShrinkSummaryDto, SnapshotNodeDto, StabilizationPollDto, StepDetailDto,
    StepSummaryDto, StudioEventDto, SuiteSummaryDto,
};
use crate::frb_generated::StreamSink;
use multipass_pbt::adapter::{CliConfig, SimulatorFault};
use multipass_pbt::generation::{ExplorationStrategy, Generator, GeneratorConfig};
use multipass_pbt::model::{
    MismatchKind, ModelConfig, MultipassAction, MultipassState, NameAllocator, ResourceSpec,
    TargetSelector, check_action_legality, instantiate, predict,
};
use multipass_pbt::runner::CleanupPolicy;
use multipass_pbt::shrink::ShrinkConfig;
use multipass_pbt::trace::{ScenarioWeights, TraceArtifact};
use multipass_pbt_studio::engine::diagnostics::{
    ObservedStateView, TraceDocument, generate_restore_stale_head_fixture,
};
use multipass_pbt_studio::engine::history::BoundedRunHistory;
use multipass_pbt_studio::engine::plan::{PlanStepStatus, TestPlan};
use multipass_pbt_studio::engine::worker::{
    ExecutablePlanItem, ExecutionMode, FaultSelection, LiveCliConfirmation, OnFailurePolicy,
    ShrinkJobResult, StudioWorker, WorkerCommand, WorkerTerminalEvent,
};
use rand::SeedableRng;
use rand::rngs::StdRng;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAX_STORED_ARTIFACTS: usize = 64;
const MAX_COMPLETED_JOBS: usize = 128;

pub(crate) enum CoordinatorCmd {
    OpenTrace {
        path: String,
        reply: mpsc::SyncSender<Result<ArtifactSummaryDto, String>>,
    },
    LoadSampleRestoreStaleHead {
        reply: mpsc::SyncSender<Result<ArtifactSummaryDto, String>>,
    },
    GenerateSeededTrace {
        seed: u64,
        steps: usize,
        reply: mpsc::SyncSender<Result<ArtifactSummaryDto, String>>,
    },
    GetArtifactSummary {
        artifact_id: String,
        reply: mpsc::SyncSender<Result<ArtifactSummaryDto, String>>,
    },
    GetStepDetail {
        artifact_id: String,
        step_index: usize,
        reply: mpsc::SyncSender<Result<StepDetailDto, String>>,
    },
    SaveArtifact {
        artifact_id: String,
        path: String,
        reply: mpsc::SyncSender<Result<(), String>>,
    },
    StartReplay {
        artifact_id: String,
        fault_selection: FaultSelectionDto,
        pacing_delay_ms: u64,
        reply: mpsc::SyncSender<Result<u64, String>>,
    },
    StartShrink {
        artifact_id: String,
        fault_selection: FaultSelectionDto,
        max_replays: usize,
        reply: mpsc::SyncSender<Result<u64, String>>,
    },
    PauseJob {
        job_id: u64,
        reply: mpsc::SyncSender<bool>,
    },
    ResumeJob {
        job_id: u64,
        reply: mpsc::SyncSender<bool>,
    },
    StopJob {
        job_id: u64,
        reply: mpsc::SyncSender<bool>,
    },
    GetJobResult {
        job_id: u64,
        reply: mpsc::SyncSender<Option<JobTerminalDto>>,
    },
    AttachSink {
        sink: StreamSink<StudioEventDto>,
    },
    GetPlanSnapshot {
        selected_index: Option<usize>,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    AddManualTest {
        name: Option<String>,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    ImportTraceIntoPlan {
        path: String,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    DuplicatePlannedTest {
        test_index: usize,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    RemovePlannedTest {
        test_index: usize,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    GenerateSuiteIntoPlan {
        base_seed: u64,
        count: usize,
        steps_per_test: usize,
        strategy: String,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    AppendRandomSchemaAction {
        test_index: usize,
        schema_index: usize,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    AppendConfiguredAction {
        test_index: usize,
        action: ActionSpecDto,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    PreviewConfiguredAction {
        test_index: usize,
        action: ActionSpecDto,
        reply: mpsc::SyncSender<Result<ActionPreviewDto, String>>,
    },
    MovePlanStep {
        test_index: usize,
        step_index: usize,
        up: bool,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    RemovePlanStep {
        test_index: usize,
        step_index: usize,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    SavePlannedTest {
        test_index: usize,
        path: String,
        reply: mpsc::SyncSender<Result<(), String>>,
    },
    GetDefaultModelConfig {
        reply: mpsc::SyncSender<Result<ModelConfigDto, String>>,
    },
    SetDefaultModelConfig {
        config: ModelConfigDto,
        reply: mpsc::SyncSender<Result<ModelConfigDto, String>>,
    },
    ResetDefaultModelConfig {
        reply: mpsc::SyncSender<Result<ModelConfigDto, String>>,
    },
    ApplyModelConfigToTest {
        test_index: usize,
        config: ModelConfigDto,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    ApplyModelConfigToAllTests {
        config: ModelConfigDto,
        reply: mpsc::SyncSender<Result<PlanSnapshotDto, String>>,
    },
    StartSimulatorExecute {
        mode: String,
        repeat_count: usize,
        on_failure: String,
        fault_selection: FaultSelectionDto,
        pacing_delay_ms: u64,
        reply: mpsc::SyncSender<Result<u64, String>>,
    },
    PrepareLiveExecute {
        binary_path: String,
        mode: String,
        repeat_count: usize,
        on_failure: String,
        cleanup_policy: String,
        reply: mpsc::SyncSender<Result<LiveConfirmDto, String>>,
    },
    ConfirmLiveExecute {
        confirmation_id: String,
        reply: mpsc::SyncSender<Result<u64, String>>,
    },
    CancelLiveExecute {
        confirmation_id: String,
        reply: mpsc::SyncSender<bool>,
    },
    GetHistory {
        reply: mpsc::SyncSender<HistorySnapshotDto>,
    },
    GetLiveProgress {
        reply: mpsc::SyncSender<Option<JobProgressDto>>,
    },
    Shutdown {
        reply: mpsc::SyncSender<()>,
    },
}

/// Single-owner coordinator owning `StudioWorker`, artifacts, active job ID, and completed job results.
pub(crate) struct CoordinatorHandle {
    tx: mpsc::Sender<CoordinatorCmd>,
    join: Option<JoinHandle<()>>,
}

impl CoordinatorHandle {
    pub(crate) fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<CoordinatorCmd>();
        let join = thread::Builder::new()
            .name("pbt-studio-ffi-coordinator".to_string())
            .spawn(move || run_coordinator_loop(rx))
            .expect("spawn coordinator thread");
        Self {
            tx,
            join: Some(join),
        }
    }

    pub(crate) fn send(&self, cmd: CoordinatorCmd) -> Result<(), String> {
        self.tx
            .send(cmd)
            .map_err(|_| "studio coordinator is shut down".to_string())
    }
}

impl Drop for CoordinatorHandle {
    fn drop(&mut self) {
        let (rtx, rrx) = mpsc::sync_channel(1);
        let _ = self.tx.send(CoordinatorCmd::Shutdown { reply: rtx });
        let _ = rrx.recv_timeout(Duration::from_secs(5));
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

struct StoredArtifact {
    doc: TraceDocument,
}

struct FrozenLiveOperation {
    confirmation_id: String,
    plan_revision: u64,
    tests: Vec<ExecutablePlanItem>,
    mode: ExecutionMode,
    on_failure: OnFailurePolicy,
    cli_config: CliConfig,
    cleanup_policy: CleanupPolicy,
    confirmation: LiveCliConfirmation,
}

struct CoordinatorState {
    worker: Option<StudioWorker>,
    active_job_id: Option<u64>,
    next_artifact_seq: u64,
    artifacts: HashMap<String, StoredArtifact>,
    artifact_order: VecDeque<String>,
    completed_jobs: HashMap<u64, JobTerminalDto>,
    completed_order: VecDeque<u64>,
    event_sink: Option<StreamSink<StudioEventDto>>,
    last_progress_push: Instant,
    plan: TestPlan,
    plan_revision: u64,
    default_model_config: ModelConfig,
    quick_rng: StdRng,
    name_alloc: NameAllocator,
    history: BoundedRunHistory,
    run_artifact_ids: HashMap<usize, String>,
    last_session_artifact_id: Option<String>,
    pending_live_confirm: Option<FrozenLiveOperation>,
    next_confirm_seq: u64,
}

impl CoordinatorState {
    fn new() -> Self {
        let mut plan = TestPlan::new();
        plan.add_manual_test("Test #1 (Manual)", ModelConfig::default());
        Self {
            worker: Some(StudioWorker::spawn(Arc::new(|| {}))),
            active_job_id: None,
            next_artifact_seq: 1,
            artifacts: HashMap::new(),
            artifact_order: VecDeque::new(),
            completed_jobs: HashMap::new(),
            completed_order: VecDeque::new(),
            event_sink: None,
            last_progress_push: Instant::now(),
            plan,
            plan_revision: 1,
            default_model_config: ModelConfig::default(),
            quick_rng: StdRng::seed_from_u64(0x5042_5453_5455_4449),
            name_alloc: NameAllocator::new(),
            history: BoundedRunHistory::default(),
            run_artifact_ids: HashMap::new(),
            last_session_artifact_id: None,
            pending_live_confirm: None,
            next_confirm_seq: 1,
        }
    }

    fn bump_plan_revision(&mut self) {
        self.plan_revision = self.plan_revision.saturating_add(1);
    }

    fn build_plan_snapshot(&self, requested_index: Option<usize>) -> PlanSnapshotDto {
        let selected_idx = if self.plan.tests.is_empty() {
            None
        } else {
            let idx = requested_index.unwrap_or(0);
            Some(idx.min(self.plan.tests.len() - 1))
        };

        let mut tests = Vec::with_capacity(self.plan.tests.len());
        let mut selected_test = None;

        for (idx, test) in self.plan.tests.iter().enumerate() {
            let eval = test.evaluate();
            let summary = PlannedTestSummaryDto {
                id: test.id,
                index: idx as u32,
                name: test.name.clone(),
                source: test.source.label().to_string(),
                step_count: test.actions.len() as u32,
                is_valid: eval.is_valid(),
                first_invalid_step: eval.first_invalid_step.as_ref().map(|(i, _)| *i as u32),
                first_invalid_reason: eval.first_invalid_step.as_ref().map(|(_, r)| r.clone()),
                changed_prediction_count: eval.changed_prediction_steps.len() as u32,
                generation_seed: test.generation.as_ref().map(|g| g.seed),
                edited_from_seed: test.edited_from_generation.as_ref().map(|g| g.seed),
            };
            if selected_idx == Some(idx) {
                let steps = eval
                    .steps
                    .iter()
                    .map(|step| {
                        let (is_legal, illegal_reason, prediction_changed_from) = match &step.status
                        {
                            PlanStepStatus::Legal { prediction_changed } => (
                                true,
                                None,
                                prediction_changed.map(|(prev, _)| prev.to_string()),
                            ),
                            PlanStepStatus::Illegal { reason } => {
                                (false, Some(reason.clone()), None)
                            }
                        };
                        let (predicted_vms, predicted_snapshots) =
                            state_to_lifecycle_and_snapshots(&step.next_state);
                        PlanStepDto {
                            index: step.index as u32,
                            family: step.action.family().to_string(),
                            cli_command: step.cli_command.clone(),
                            predicted_outcome: step.predicted_outcome.to_string(),
                            is_legal,
                            illegal_reason,
                            prediction_changed_from,
                            action: to_action_spec_dto(&step.action),
                            predicted_vms,
                            predicted_snapshots,
                        }
                    })
                    .collect();

                let (end_vms, end_snapshots) = state_to_lifecycle_and_snapshots(&eval.end_state);
                let mut known_vm_names: Vec<String> = eval.end_state.vms.keys().cloned().collect();
                for deleted in &eval.end_state.deleted_vms {
                    if !known_vm_names.contains(deleted) {
                        known_vm_names.push(deleted.clone());
                    }
                }
                known_vm_names.sort();

                let mut known_snapshots = Vec::new();
                for (vm_name, vm) in &eval.end_state.vms {
                    for snap_name in vm.snapshots.keys() {
                        known_snapshots.push(format!("{vm_name}.{snap_name}"));
                    }
                }
                known_snapshots.sort();

                let legal_next_schemas = eval
                    .legal_next_schemas
                    .iter()
                    .enumerate()
                    .map(|(s_idx, s)| SchemaSuggestionDto {
                        schema_index: s_idx as u32,
                        family: s.family.to_string(),
                        scenario_class: s.class.to_string(),
                        label: format!("{:?}", s.schema),
                        cli_command: s.cli_command.clone(),
                        predicted_outcome: s.predicted_outcome.to_string(),
                        probe_action: to_action_spec_dto(&s.probe_action),
                    })
                    .collect();

                selected_test = Some(PlannedTestDetailDto {
                    summary: summary.clone(),
                    config: to_model_config_dto(&test.config),
                    steps,
                    end_vms,
                    end_snapshots,
                    legal_next_schemas,
                    known_vm_names,
                    known_snapshots,
                });
            }
            tests.push(summary);
        }

        let last_suite_summary = self
            .plan
            .last_suite_summary
            .as_ref()
            .map(|s| SuiteSummaryDto {
                generated_count: s.generated_count as u32,
                total_steps: s.total_steps as u32,
                unique_atoms_covered: s.unique_atoms_covered as u32,
                target_atoms: s.target_atoms as u32,
            });

        PlanSnapshotDto {
            plan_revision: self.plan_revision,
            tests,
            selected_test_index: selected_idx.map(|i| i as u32),
            selected_test,
            last_suite_summary,
            default_config: to_model_config_dto(&self.default_model_config),
        }
    }

    fn store_artifact(&mut self, doc: TraceDocument) -> String {
        let id = format!("art-{}", self.next_artifact_seq);
        self.next_artifact_seq += 1;
        self.artifacts.insert(id.clone(), StoredArtifact { doc });
        self.artifact_order.push_back(id.clone());
        while self.artifact_order.len() > MAX_STORED_ARTIFACTS {
            if let Some(old_id) = self.artifact_order.pop_front() {
                self.artifacts.remove(&old_id);
            }
        }
        id
    }

    fn record_terminal(&mut self, job_id: u64, dto: JobTerminalDto) {
        self.completed_jobs.insert(job_id, dto.clone());
        self.completed_order.push_back(job_id);
        while self.completed_order.len() > MAX_COMPLETED_JOBS {
            if let Some(old) = self.completed_order.pop_front() {
                self.completed_jobs.remove(&old);
            }
        }
        if self.active_job_id == Some(job_id) {
            self.active_job_id = None;
        }
        if let Some(s) = self.event_sink.as_ref() {
            let _ = s.add(StudioEventDto {
                progress: None,
                terminal: Some(dto),
            });
        }
    }

    fn drain_worker_events(&mut self) {
        let events = match self.worker.as_ref() {
            Some(w) => w.drain_terminal_events(),
            None => Vec::new(),
        };
        for ev in events {
            match ev {
                WorkerTerminalEvent::ReplayFinished {
                    job_id,
                    resolved_fault,
                    trace,
                    expected_signature_matched,
                } => {
                    let fault_label = resolved_fault.map(|f| f.cli_name()).unwrap_or("none");
                    let doc = TraceDocument::from_trace(
                        trace,
                        format!("Simulator Replay (fault: {fault_label})"),
                        None,
                    );
                    let status = doc.status().to_string();
                    let artifact_id = self.store_artifact(doc);
                    let dto = JobTerminalDto {
                        job_id,
                        kind: "replay".to_string(),
                        status,
                        artifact_id: Some(artifact_id),
                        resolved_fault: resolved_fault.map(|f| f.cli_name().to_string()),
                        expected_signature_matched,
                        shrink_summary: None,
                        error_message: None,
                    };
                    self.record_terminal(job_id, dto);
                }
                WorkerTerminalEvent::ShrinkFinished {
                    job_id,
                    resolved_fault,
                    result,
                } => {
                    let fault_label = resolved_fault.map(|f| f.cli_name()).unwrap_or("none");
                    let dto = match *result {
                        ShrinkJobResult::Minimized { trace, summary } => {
                            let label = format!(
                                "Minimized ({} -> {} steps, fault: {fault_label})",
                                summary.original_action_count,
                                trace.actions.len()
                            );
                            let doc = TraceDocument::from_trace(trace, label, None);
                            let artifact_id = self.store_artifact(doc);
                            JobTerminalDto {
                                job_id,
                                kind: "shrink".to_string(),
                                status: if summary.cancelled {
                                    "CancelledWithIncumbent".to_string()
                                } else {
                                    "Minimized".to_string()
                                },
                                artifact_id: Some(artifact_id),
                                resolved_fault: resolved_fault.map(|f| f.cli_name().to_string()),
                                expected_signature_matched: Some(true),
                                shrink_summary: Some(to_shrink_summary_dto(&summary)),
                                error_message: None,
                            }
                        }
                        ShrinkJobResult::BaselineNotReproducible { summary, .. } => {
                            JobTerminalDto {
                                job_id,
                                kind: "shrink".to_string(),
                                status: "BaselineNotReproducible".to_string(),
                                artifact_id: None,
                                resolved_fault: resolved_fault.map(|f| f.cli_name().to_string()),
                                expected_signature_matched: Some(false),
                                shrink_summary: Some(to_shrink_summary_dto(&summary)),
                                error_message: Some(
                                    "Baseline did not reproduce target failure signature."
                                        .to_string(),
                                ),
                            }
                        }
                        ShrinkJobResult::AbortedWithoutIncumbent { error, summary, .. } => {
                            JobTerminalDto {
                                job_id,
                                kind: "shrink".to_string(),
                                status: "AbortedWithoutIncumbent".to_string(),
                                artifact_id: None,
                                resolved_fault: resolved_fault.map(|f| f.cli_name().to_string()),
                                expected_signature_matched: None,
                                shrink_summary: Some(to_shrink_summary_dto(&summary)),
                                error_message: Some(format!(
                                    "Aborted in {}: {}",
                                    error.phase, error.error
                                )),
                            }
                        }
                        ShrinkJobResult::CancelledBeforeBaseline { summary } => JobTerminalDto {
                            job_id,
                            kind: "shrink".to_string(),
                            status: "CancelledBeforeBaseline".to_string(),
                            artifact_id: None,
                            resolved_fault: resolved_fault.map(|f| f.cli_name().to_string()),
                            expected_signature_matched: None,
                            shrink_summary: Some(to_shrink_summary_dto(&summary)),
                            error_message: None,
                        },
                    };
                    self.record_terminal(job_id, dto);
                }
                WorkerTerminalEvent::JobError {
                    job_id, message, ..
                } => {
                    let dto = JobTerminalDto {
                        job_id,
                        kind: "error".to_string(),
                        status: "Error".to_string(),
                        artifact_id: None,
                        resolved_fault: None,
                        expected_signature_matched: None,
                        shrink_summary: None,
                        error_message: Some(message),
                    };
                    self.record_terminal(job_id, dto);
                }
                WorkerTerminalEvent::PlanRunFinished {
                    test_name,
                    cycle,
                    trace,
                    ..
                } => {
                    let doc = TraceDocument::from_trace(
                        Arc::clone(&trace),
                        format!("{test_name} (cycle {cycle})"),
                        None,
                    );
                    let artifact_id = self.store_artifact(doc);
                    let entry = self.history.record_run(test_name, cycle, trace);
                    self.run_artifact_ids
                        .insert(entry.run_number, artifact_id.clone());
                    self.last_session_artifact_id = Some(artifact_id);
                }
                WorkerTerminalEvent::PlanSessionCompleted {
                    job_id,
                    runs_executed,
                    stopped_by_user,
                    stopped_by_failure,
                } => {
                    let status = if stopped_by_user {
                        "Cancelled".to_string()
                    } else if stopped_by_failure {
                        "Failed".to_string()
                    } else {
                        "Passed".to_string()
                    };
                    let dto = JobTerminalDto {
                        job_id,
                        kind: "execute".to_string(),
                        status,
                        artifact_id: self.last_session_artifact_id.clone(),
                        resolved_fault: None,
                        expected_signature_matched: None,
                        shrink_summary: None,
                        error_message: if runs_executed == 0 && !stopped_by_user {
                            Some("No runs executed.".to_string())
                        } else {
                            None
                        },
                    };
                    self.record_terminal(job_id, dto);
                }
            }
        }

        if self.active_job_id.is_some()
            && self.last_progress_push.elapsed() >= Duration::from_millis(80)
            && let Some(prog_dto) = self.build_live_progress_dto()
            && let Some(s) = self.event_sink.as_ref()
        {
            self.last_progress_push = Instant::now();
            let _ = s.add(StudioEventDto {
                progress: Some(prog_dto),
                terminal: None,
            });
        }
    }

    fn build_live_progress_dto(&self) -> Option<JobProgressDto> {
        let w = self.worker.as_ref()?;
        let prog = w.latest_progress()?;
        let (live_stdout_tail, live_stderr_tail) = if prog.kind.is_shrink() {
            (String::new(), String::new())
        } else {
            w.live_output_snapshot()
        };
        Some(JobProgressDto {
            job_id: prog.job_id,
            is_shrink: prog.kind.is_shrink(),
            phase_label: prog.phase_label,
            detail: prog.detail,
            completed_units: prog.completed_units as u32,
            total_units: prog.total_units as u32,
            best_shrink_len: prog.best_shrink_len.map(|n| n as u32),
            paused: prog.paused,
            stop_requested: prog.stop_requested,
            live_stdout_tail,
            live_stderr_tail,
            observation_status: prog.observation_status,
            preview_step_index: prog.preview_step_index.map(|i| i as u32),
        })
    }

    fn build_history_snapshot(&self) -> HistorySnapshotDto {
        let to_dto = |e: &multipass_pbt_studio::engine::history::RunHistoryEntry| HistoryEntryDto {
            run_number: e.run_number as u32,
            test_name: e.test_name.clone(),
            cycle: e.cycle as u32,
            status: e.status.to_string(),
            failure_signature: e.failure_signature.as_ref().map(|s| s.to_string()),
            executed_steps: e.executed_steps as u32,
            total_actions: e.total_actions as u32,
            total_duration_ms: e.total_duration_ms,
            artifact_id: self.run_artifact_ids.get(&e.run_number).cloned(),
        };
        HistorySnapshotDto {
            total_runs: self.history.counters.total_runs as u32,
            passed_runs: self.history.counters.passed_runs as u32,
            failed_runs: self.history.counters.failed_runs as u32,
            infra_error_runs: self.history.counters.infra_error_runs as u32,
            cancelled_runs: self.history.counters.cancelled_runs as u32,
            recent_runs: self.history.recent_runs.iter().map(to_dto).collect(),
            retained_failures: self.history.retained_failures.iter().map(to_dto).collect(),
        }
    }

    fn collect_executable_plan(&self) -> Result<Vec<ExecutablePlanItem>, String> {
        if self.plan.tests.is_empty() {
            return Err("test plan is empty; add or generate at least one test first".to_string());
        }
        let mut items = Vec::with_capacity(self.plan.tests.len());
        for test in &self.plan.tests {
            let eval = test.evaluate();
            if let Some((idx, reason)) = eval.first_invalid_step {
                return Err(format!(
                    "test `{}` has illegal step #{idx}: {reason}",
                    test.name
                ));
            }
            items.push(ExecutablePlanItem {
                name: test.name.clone(),
                config: test.config.clone(),
                actions: test.actions.clone(),
                generation: test.generation.clone(),
            });
        }
        Ok(items)
    }
}

fn run_coordinator_loop(rx: mpsc::Receiver<CoordinatorCmd>) {
    let mut state = CoordinatorState::new();

    loop {
        state.drain_worker_events();

        let timeout = if state.active_job_id.is_some() {
            Duration::from_millis(20)
        } else {
            Duration::from_millis(100)
        };
        match rx.recv_timeout(timeout) {
            Ok(cmd) => match cmd {
                CoordinatorCmd::OpenTrace { path, reply } => {
                    let res = TraceDocument::load_from_path(&PathBuf::from(&path))
                        .map_err(|e| e.to_string())
                        .map(|doc| {
                            let summary_doc = doc.clone();
                            let id = state.store_artifact(doc);
                            to_artifact_summary_dto(&id, &summary_doc)
                        });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::LoadSampleRestoreStaleHead { reply } => {
                    let trace = generate_restore_stale_head_fixture();
                    let doc = TraceDocument::from_trace(
                        Arc::new(trace),
                        "Sample: restore-stale-head",
                        None,
                    );
                    let summary_doc = doc.clone();
                    let id = state.store_artifact(doc);
                    let _ = reply.send(Ok(to_artifact_summary_dto(&id, &summary_doc)));
                }
                CoordinatorCmd::GenerateSeededTrace { seed, steps, reply } => {
                    let cfg = ModelConfig::default();
                    let gen_cfg = GeneratorConfig {
                        seed,
                        steps,
                        strategy: ExplorationStrategy::CoverageGuided,
                        weights: ScenarioWeights::default(),
                        campaign_base_seed: None,
                        case_index: None,
                    };
                    let res = Generator::generate_trace(&cfg, &gen_cfg)
                        .map_err(|e| e.to_string())
                        .map(|(trace, _)| {
                            let doc = TraceDocument::from_trace(
                                Arc::new(trace),
                                format!("Generated (seed {seed})"),
                                None,
                            );
                            let summary_doc = doc.clone();
                            let id = state.store_artifact(doc);
                            to_artifact_summary_dto(&id, &summary_doc)
                        });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::GetArtifactSummary { artifact_id, reply } => {
                    let res = state
                        .artifacts
                        .get(&artifact_id)
                        .map(|stored| to_artifact_summary_dto(&artifact_id, &stored.doc))
                        .ok_or_else(|| format!("unknown artifact_id `{artifact_id}`"));
                    let _ = reply.send(res);
                }
                CoordinatorCmd::GetStepDetail {
                    artifact_id,
                    step_index,
                    reply,
                } => {
                    let res = state
                        .artifacts
                        .get(&artifact_id)
                        .ok_or_else(|| format!("unknown artifact_id `{artifact_id}`"))
                        .and_then(|stored| {
                            stored
                                .doc
                                .steps
                                .get(step_index)
                                .map(|step| to_step_detail_dto(&stored.doc, step))
                                .ok_or_else(|| format!("step index {step_index} out of bounds"))
                        });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::SaveArtifact {
                    artifact_id,
                    path,
                    reply,
                } => {
                    let res = state
                        .artifacts
                        .get(&artifact_id)
                        .ok_or_else(|| format!("unknown artifact_id `{artifact_id}`"))
                        .and_then(|stored| {
                            stored
                                .doc
                                .trace
                                .save(&PathBuf::from(&path))
                                .map_err(|e| format!("failed to save `{path}`: {e}"))
                        });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::StartReplay {
                    artifact_id,
                    fault_selection,
                    pacing_delay_ms,
                    reply,
                } => {
                    let Some(w) = state.worker.as_ref() else {
                        let _ = reply.send(Err("studio is shutting down".to_string()));
                        continue;
                    };
                    let res = state
                        .artifacts
                        .get(&artifact_id)
                        .ok_or_else(|| format!("unknown artifact_id `{artifact_id}`"))
                        .and_then(|stored| {
                            let fault = parse_fault_selection(&fault_selection)?;
                            w.submit(WorkerCommand::ReplayInSimulator {
                                trace: Arc::clone(&stored.doc.trace),
                                fault_selection: fault,
                                cleanup_policy: CleanupPolicy::Always,
                                pacing_delay_ms,
                            })
                            .map_err(|e| e.to_string())
                        });
                    if let Ok(job_id) = res {
                        state.active_job_id = Some(job_id);
                    }
                    let _ = reply.send(res);
                }
                CoordinatorCmd::StartShrink {
                    artifact_id,
                    fault_selection,
                    max_replays,
                    reply,
                } => {
                    let Some(w) = state.worker.as_ref() else {
                        let _ = reply.send(Err("studio is shutting down".to_string()));
                        continue;
                    };
                    let res = state
                        .artifacts
                        .get(&artifact_id)
                        .ok_or_else(|| format!("unknown artifact_id `{artifact_id}`"))
                        .and_then(|stored| {
                            stored.doc.shrink_eligibility()?;
                            let fault = parse_fault_selection(&fault_selection)?;
                            w.submit(WorkerCommand::ShrinkInSimulator {
                                trace: Arc::clone(&stored.doc.trace),
                                fault_selection: fault,
                                shrink_config: ShrinkConfig {
                                    max_replays: max_replays.max(1),
                                    allow_infrastructure_failures: false,
                                    cleanup_policy: CleanupPolicy::Always,
                                },
                            })
                            .map_err(|e| e.to_string())
                        });
                    if let Ok(job_id) = res {
                        state.active_job_id = Some(job_id);
                    }
                    let _ = reply.send(res);
                }
                CoordinatorCmd::PauseJob { job_id, reply } => {
                    let ok = if state.active_job_id == Some(job_id)
                        && let Some(w) = state.worker.as_ref()
                    {
                        w.request_pause();
                        true
                    } else {
                        false
                    };
                    let _ = reply.send(ok);
                }
                CoordinatorCmd::ResumeJob { job_id, reply } => {
                    let ok = if state.active_job_id == Some(job_id)
                        && let Some(w) = state.worker.as_ref()
                    {
                        w.request_resume();
                        true
                    } else {
                        false
                    };
                    let _ = reply.send(ok);
                }
                CoordinatorCmd::StopJob { job_id, reply } => {
                    let ok = if state.active_job_id == Some(job_id)
                        && let Some(w) = state.worker.as_ref()
                    {
                        w.request_stop();
                        true
                    } else {
                        false
                    };
                    let _ = reply.send(ok);
                }
                CoordinatorCmd::GetJobResult { job_id, reply } => {
                    let _ = reply.send(state.completed_jobs.get(&job_id).cloned());
                }
                CoordinatorCmd::AttachSink { sink } => {
                    state.event_sink = Some(sink);
                }
                CoordinatorCmd::GetPlanSnapshot {
                    selected_index,
                    reply,
                } => {
                    let _ = reply.send(Ok(state.build_plan_snapshot(selected_index)));
                }
                CoordinatorCmd::AddManualTest { name, reply } => {
                    let test_name = name.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
                        format!("Test #{} (Manual)", state.plan.tests.len() + 1)
                    });
                    let idx = state
                        .plan
                        .add_manual_test(test_name, state.default_model_config.clone());
                    state.bump_plan_revision();
                    let _ = reply.send(Ok(state.build_plan_snapshot(Some(idx))));
                }
                CoordinatorCmd::ImportTraceIntoPlan { path, reply } => {
                    let p = PathBuf::from(&path);
                    let res = TraceArtifact::load_validated(&p)
                        .map_err(|e| format!("failed to import trace `{path}`: {e}"))
                        .map(|trace| {
                            let label = p
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("Imported Trace")
                                .to_string();
                            let idx = state.plan.add_from_trace(label, &trace);
                            state.bump_plan_revision();
                            state.build_plan_snapshot(Some(idx))
                        });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::DuplicatePlannedTest { test_index, reply } => {
                    let res = state
                        .plan
                        .duplicate_test(test_index)
                        .ok_or_else(|| format!("test index {test_index} out of range"))
                        .map(|new_idx| {
                            state.bump_plan_revision();
                            state.build_plan_snapshot(Some(new_idx))
                        });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::RemovePlannedTest { test_index, reply } => {
                    if test_index >= state.plan.tests.len() {
                        let _ = reply.send(Err(format!("test index {test_index} out of range")));
                    } else {
                        state.plan.remove_test(test_index);
                        state.bump_plan_revision();
                        let next_sel = if state.plan.tests.is_empty() {
                            None
                        } else {
                            Some(test_index.min(state.plan.tests.len() - 1))
                        };
                        let _ = reply.send(Ok(state.build_plan_snapshot(next_sel)));
                    }
                }
                CoordinatorCmd::GenerateSuiteIntoPlan {
                    base_seed,
                    count,
                    steps_per_test,
                    strategy,
                    reply,
                } => {
                    let res = parse_strategy(&strategy).and_then(|strat| {
                        if let Err(err) = state.default_model_config.validate() {
                            return Err(format!("invalid ModelConfig: {err}"));
                        }
                        if state.default_model_config.pinned_image.trim().is_empty() {
                            return Err("pinned_image must not be empty".to_string());
                        }
                        let specs = TestPlan::build_independent_specs(
                            base_seed,
                            count.clamp(1, 100),
                            steps_per_test.clamp(1, 200),
                            strat,
                            ScenarioWeights::default(),
                            &state.default_model_config,
                        );
                        let first_new_idx = state.plan.tests.len();
                        state.plan.generate_suite(&specs)?;
                        state.bump_plan_revision();
                        Ok(state.build_plan_snapshot(Some(first_new_idx)))
                    });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::AppendRandomSchemaAction {
                    test_index,
                    schema_index,
                    reply,
                } => {
                    let res = state
                        .plan
                        .tests
                        .get(test_index)
                        .ok_or_else(|| format!("test index {test_index} out of range"))
                        .and_then(|test| {
                            let eval = test.evaluate();
                            let suggestion =
                                eval.legal_next_schemas.get(schema_index).ok_or_else(|| {
                                    format!("schema index {schema_index} out of range")
                                })?;
                            let action = instantiate(
                                &suggestion.schema,
                                &eval.end_state,
                                &test.config,
                                &mut state.quick_rng,
                                &mut state.name_alloc,
                            );
                            Ok(action)
                        })
                        .map(|action| {
                            state.plan.tests[test_index].append_action(action);
                            state.bump_plan_revision();
                            state.build_plan_snapshot(Some(test_index))
                        });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::AppendConfiguredAction {
                    test_index,
                    action,
                    reply,
                } => {
                    let res = from_action_spec_dto(&action).and_then(|parsed| {
                        let test = state
                            .plan
                            .tests
                            .get_mut(test_index)
                            .ok_or_else(|| format!("test index {test_index} out of range"))?;
                        test.append_action(parsed);
                        state.bump_plan_revision();
                        Ok(state.build_plan_snapshot(Some(test_index)))
                    });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::PreviewConfiguredAction {
                    test_index,
                    action,
                    reply,
                } => {
                    let res = from_action_spec_dto(&action).and_then(|parsed| {
                        let test = state
                            .plan
                            .tests
                            .get(test_index)
                            .ok_or_else(|| format!("test index {test_index} out of range"))?;
                        let eval = test.evaluate();
                        let pred = predict(&eval.end_state, &parsed);
                        let legality =
                            check_action_legality(&eval.end_state, &parsed, &pred, &test.config);
                        let cli_command = format!(
                            "multipass {}",
                            parsed.to_cli_args(&test.config.pinned_image).join(" ")
                        );
                        let (is_legal, illegal_reason) = match legality {
                            Ok(_) => (true, None),
                            Err(err) => (false, Some(err.to_string())),
                        };
                        Ok(ActionPreviewDto {
                            cli_command,
                            predicted_outcome: pred.outcome.to_string(),
                            is_legal,
                            illegal_reason,
                        })
                    });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::MovePlanStep {
                    test_index,
                    step_index,
                    up,
                    reply,
                } => {
                    let res = if let Some(test) = state.plan.tests.get_mut(test_index) {
                        if up {
                            test.move_action_up(step_index);
                        } else {
                            test.move_action_down(step_index);
                        }
                        state.bump_plan_revision();
                        Ok(state.build_plan_snapshot(Some(test_index)))
                    } else {
                        Err(format!("test index {test_index} out of range"))
                    };
                    let _ = reply.send(res);
                }
                CoordinatorCmd::RemovePlanStep {
                    test_index,
                    step_index,
                    reply,
                } => {
                    let res = if let Some(test) = state.plan.tests.get_mut(test_index) {
                        test.remove_action(step_index);
                        state.bump_plan_revision();
                        Ok(state.build_plan_snapshot(Some(test_index)))
                    } else {
                        Err(format!("test index {test_index} out of range"))
                    };
                    let _ = reply.send(res);
                }
                CoordinatorCmd::SavePlannedTest {
                    test_index,
                    path,
                    reply,
                } => {
                    let res = state
                        .plan
                        .tests
                        .get(test_index)
                        .ok_or_else(|| format!("test index {test_index} out of range"))
                        .and_then(|test| test.to_planned_trace())
                        .and_then(|trace| {
                            trace
                                .save(&PathBuf::from(&path))
                                .map_err(|e| format!("failed to save planned test `{path}`: {e}"))
                        });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::GetDefaultModelConfig { reply } => {
                    let _ = reply.send(Ok(to_model_config_dto(&state.default_model_config)));
                }
                CoordinatorCmd::SetDefaultModelConfig { config, reply } => {
                    let cfg = from_model_config_dto(&config);
                    state.default_model_config = cfg;
                    let _ = reply.send(Ok(to_model_config_dto(&state.default_model_config)));
                }
                CoordinatorCmd::ResetDefaultModelConfig { reply } => {
                    state.default_model_config = ModelConfig::default();
                    let _ = reply.send(Ok(to_model_config_dto(&state.default_model_config)));
                }
                CoordinatorCmd::ApplyModelConfigToTest {
                    test_index,
                    config,
                    reply,
                } => {
                    let cfg = from_model_config_dto(&config);
                    let res = validate_model_config(&cfg).and_then(|()| {
                        let test = state
                            .plan
                            .tests
                            .get_mut(test_index)
                            .ok_or_else(|| format!("test index {test_index} out of range"))?;
                        test.config = cfg.clone();
                        state.default_model_config = cfg;
                        state.bump_plan_revision();
                        Ok(state.build_plan_snapshot(Some(test_index)))
                    });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::ApplyModelConfigToAllTests { config, reply } => {
                    let cfg = from_model_config_dto(&config);
                    let res = validate_model_config(&cfg).map(|()| {
                        for test in &mut state.plan.tests {
                            test.config = cfg.clone();
                        }
                        state.default_model_config = cfg;
                        state.bump_plan_revision();
                        state.build_plan_snapshot(Some(0))
                    });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::StartSimulatorExecute {
                    mode,
                    repeat_count,
                    on_failure,
                    fault_selection,
                    pacing_delay_ms,
                    reply,
                } => {
                    let Some(w) = state.worker.as_ref() else {
                        let _ = reply.send(Err("studio is shutting down".to_string()));
                        continue;
                    };
                    let res = state.collect_executable_plan().and_then(|tests| {
                        let exec_mode = parse_execution_mode(&mode, repeat_count)?;
                        let fail_policy = parse_on_failure(&on_failure)?;
                        let fault = match parse_fault_selection(&fault_selection)? {
                            FaultSelection::Specific(f) => Some(f),
                            FaultSelection::Recorded | FaultSelection::NoFault => None,
                        };
                        state.last_session_artifact_id = None;
                        w.submit(WorkerCommand::RunPlanInSimulator {
                            tests,
                            mode: exec_mode,
                            on_failure: fail_policy,
                            fault,
                            cleanup_policy: CleanupPolicy::Always,
                            pacing_delay_ms,
                        })
                        .map_err(|e| e.to_string())
                    });
                    if let Ok(job_id) = res {
                        state.active_job_id = Some(job_id);
                    }
                    let _ = reply.send(res);
                }
                CoordinatorCmd::PrepareLiveExecute {
                    binary_path,
                    mode,
                    repeat_count,
                    on_failure,
                    cleanup_policy,
                    reply,
                } => {
                    let res = state.collect_executable_plan().and_then(|tests| {
                        let bin = binary_path.trim().to_string();
                        if bin.is_empty() {
                            return Err("multipass binary path must not be empty".to_string());
                        }
                        let exec_mode = parse_execution_mode(&mode, repeat_count)?;
                        let fail_policy = parse_on_failure(&on_failure)?;
                        let cleanup = parse_cleanup_policy(&cleanup_policy)?;
                        let cli_config = CliConfig {
                            multipass_bin: bin.clone(),
                            ..CliConfig::default()
                        };
                        let total_steps: usize = tests.iter().map(|t| t.actions.len()).sum();
                        let op_summary = format!(
                            "Execute {} planned test(s) ({} steps/cycle, {})",
                            tests.len(),
                            total_steps,
                            exec_mode.describe()
                        );
                        let budget_summary = format!(
                            "{} cycle(s), cleanup={cleanup:?}, on_failure={fail_policy:?}",
                            exec_mode.cycles()
                        );
                        let confirmation = LiveCliConfirmation::confirm(
                            bin.clone(),
                            op_summary.clone(),
                            budget_summary.clone(),
                        );
                        let confirmation_id = format!("live-confirm-{}", state.next_confirm_seq);
                        state.next_confirm_seq += 1;
                        let plan_revision = state.plan_revision;
                        let dto = LiveConfirmDto {
                            confirmation_id: confirmation_id.clone(),
                            binary_path: bin,
                            operation_summary: op_summary,
                            budget_summary,
                            warning: LiveCliConfirmation::DESTRUCTIVE_WARNING.to_string(),
                            plan_revision,
                        };
                        state.pending_live_confirm = Some(FrozenLiveOperation {
                            confirmation_id,
                            plan_revision,
                            tests,
                            mode: exec_mode,
                            on_failure: fail_policy,
                            cli_config,
                            cleanup_policy: cleanup,
                            confirmation,
                        });
                        Ok(dto)
                    });
                    let _ = reply.send(res);
                }
                CoordinatorCmd::ConfirmLiveExecute {
                    confirmation_id,
                    reply,
                } => {
                    // Always consume the pending confirmation (single-use).
                    let frozen = state.pending_live_confirm.take();
                    let Some(w) = state.worker.as_ref() else {
                        let _ = reply.send(Err("studio is shutting down".to_string()));
                        continue;
                    };
                    let res = match frozen {
                        None => Err(
                            "no pending live confirmation (already used, cancelled, or not prepared)"
                                .to_string(),
                        ),
                        Some(op) if op.confirmation_id != confirmation_id => {
                            Err("confirmation_id mismatch (single-use token consumed)".to_string())
                        }
                        Some(op) if op.plan_revision != state.plan_revision => Err(
                            "test plan changed after confirmation was prepared; please prepare again"
                                .to_string(),
                        ),
                        Some(op) => {
                            state.last_session_artifact_id = None;
                            w.submit(WorkerCommand::RunPlanInLiveCli {
                                tests: op.tests,
                                mode: op.mode,
                                on_failure: op.on_failure,
                                cli_config: op.cli_config,
                                cleanup_policy: op.cleanup_policy,
                                confirmation: op.confirmation,
                            })
                            .map_err(|e| e.to_string())
                        }
                    };
                    if let Ok(job_id) = res {
                        state.active_job_id = Some(job_id);
                    }
                    let _ = reply.send(res);
                }
                CoordinatorCmd::CancelLiveExecute {
                    confirmation_id,
                    reply,
                } => {
                    let cancelled = if state
                        .pending_live_confirm
                        .as_ref()
                        .is_some_and(|op| op.confirmation_id == confirmation_id)
                    {
                        state.pending_live_confirm = None;
                        true
                    } else {
                        false
                    };
                    let _ = reply.send(cancelled);
                }
                CoordinatorCmd::GetHistory { reply } => {
                    let _ = reply.send(state.build_history_snapshot());
                }
                CoordinatorCmd::GetLiveProgress { reply } => {
                    let _ = reply.send(state.build_live_progress_dto());
                }
                CoordinatorCmd::Shutdown { reply } => {
                    if let Some(w) = state.worker.take() {
                        w.request_stop();
                        drop(w);
                    }
                    let _ = reply.send(());
                    break;
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(w) = state.worker.take() {
                    w.request_stop();
                    drop(w);
                }
                break;
            }
        }
    }
}

fn parse_fault_selection(dto: &FaultSelectionDto) -> Result<FaultSelection, String> {
    match dto.mode.as_str() {
        "recorded" => Ok(FaultSelection::Recorded),
        "none" => Ok(FaultSelection::NoFault),
        "specific" => {
            let name = dto
                .specific_cli_name
                .as_deref()
                .ok_or_else(|| "specific fault selection missing cli_name".to_string())?;
            name.parse::<SimulatorFault>().map(FaultSelection::Specific)
        }
        other => Err(format!("invalid fault selection mode `{other}`")),
    }
}

fn to_artifact_summary_dto(id: &str, doc: &TraceDocument) -> ArtifactSummaryDto {
    let recorded_fault = doc
        .trace
        .environment
        .as_ref()
        .and_then(|e| e.simulator_fault)
        .map(|f| f.cli_name().to_string());
    let (shrink_eligible, shrink_disabled_reason) = match doc.shrink_eligibility() {
        Ok(()) => (true, None),
        Err(reason) => (false, Some(reason)),
    };
    let setup_error = doc
        .setup_error()
        .map(|e| format!("[{}] {}", e.phase, e.error));
    let failure_signature = doc.failure_signature().map(|s| s.to_string());
    let generation_seed = doc.trace.generation.as_ref().map(|g| g.seed);

    let steps = doc
        .steps
        .iter()
        .map(|s| StepSummaryDto {
            index: s.index as u32,
            cli_command: s.cli_command.clone(),
            verdict: s.verdict.label().to_string(),
            command_outcome: s.command_outcome.short_label(),
            command_time: s.command_time.format_human(),
            total_step_time: s.total_step_time.format_human(),
        })
        .collect();

    let timing_rows = doc
        .timing_table
        .rows
        .iter()
        .map(|r| CommandTimingRowDto {
            family: format!("{:?}", r.family),
            executions: r.executions as u32,
            passed: r.passed as u32,
            expected_rejections: r.expected_rejections as u32,
            failed: r.failed as u32,
            cmd_avg: r
                .command_timing
                .as_ref()
                .map(|d| format!("{} ms", d.avg_ms))
                .unwrap_or_else(|| "not recorded".to_string()),
            cmd_max: r
                .command_timing
                .as_ref()
                .map(|d| format!("{} ms", d.max_ms))
                .unwrap_or_else(|| "not recorded".to_string()),
            total_step_avg: r
                .total_step_timing
                .as_ref()
                .map(|d| format!("{} ms", d.avg_ms))
                .unwrap_or_else(|| "not recorded".to_string()),
        })
        .collect();

    ArtifactSummaryDto {
        artifact_id: id.to_string(),
        label: doc.label.clone(),
        status: doc.status().to_string(),
        action_count: doc.trace.actions.len() as u32,
        executed_count: doc.trace.steps.len() as u32,
        total_duration_ms: doc.trace.total_duration_ms,
        failing_step: doc.trace.failing_step.map(|i| i as u32),
        default_selected_step: doc.default_selected_step().map(|i| i as u32),
        recorded_fault,
        failure_signature,
        setup_error,
        shrink_eligible,
        shrink_disabled_reason,
        generation_seed,
        steps,
        timing_rows,
    }
}

fn to_step_detail_dto(
    doc: &TraceDocument,
    step: &multipass_pbt_studio::engine::diagnostics::StepDiagnostic,
) -> StepDetailDto {
    let expected_vms: Vec<LifecycleVmDto> = step
        .expected_state
        .vms
        .iter()
        .map(|(name, vm)| LifecycleVmDto {
            name: name.clone(),
            state: format!("{:?}", vm.lifecycle),
        })
        .chain(
            step.expected_state
                .deleted_vms
                .iter()
                .map(|name| LifecycleVmDto {
                    name: name.clone(),
                    state: "Absent".to_string(),
                }),
        )
        .collect();

    let (has_observation, no_observation_reason, observed_vms, observed_snapshots) =
        match &step.observed {
            ObservedStateView::Present(raw) => {
                let mut vms: Vec<LifecycleVmDto> = raw
                    .list_entries
                    .iter()
                    .map(|(name, e)| LifecycleVmDto {
                        name: name.clone(),
                        state: e.state.clone(),
                    })
                    .collect();
                for (vm, is_missing) in &raw.deleted_info_missing {
                    if *is_missing && !raw.list_entries.contains_key(vm) {
                        vms.push(LifecycleVmDto {
                            name: vm.clone(),
                            state: "Absent".to_string(),
                        });
                    }
                }
                let mut snaps = Vec::new();
                let mismatched = collect_mismatched_snaps(&step.mismatches);
                for (vm_name, det) in &raw.snapshots_detailed {
                    for (snap_name, info) in det {
                        snaps.push(SnapshotNodeDto {
                            vm_name: vm_name.clone(),
                            name: snap_name.clone(),
                            parent: (!info.parent.is_empty()).then(|| info.parent.clone()),
                            is_model_head: false,
                            is_mismatched: mismatched.contains(snap_name),
                        });
                    }
                }
                (true, None, vms, snaps)
            }
            ObservedStateView::NoObservation { reason } => {
                (false, Some(reason.clone()), Vec::new(), Vec::new())
            }
        };

    let mismatched = collect_mismatched_snaps(&step.mismatches);
    let mut expected_snapshots = Vec::new();
    for (vm_name, vm) in &step.expected_state.vms {
        for (snap_name, snap) in &vm.snapshots {
            expected_snapshots.push(SnapshotNodeDto {
                vm_name: vm_name.clone(),
                name: snap_name.clone(),
                parent: snap.parent.clone(),
                is_model_head: vm.head_snapshot.as_deref() == Some(snap_name.as_str()),
                is_mismatched: mismatched.contains(snap_name),
            });
        }
    }

    let explanations = step
        .explanations
        .iter()
        .map(|e| MismatchExplanationDto {
            kind: e.kind.to_string(),
            headline: e.headline.clone(),
            inferred_cause: e.inferred_cause.clone(),
            sources: e.sources.clone(),
            expected_raw: e.expected_raw.clone(),
            observed_raw: e.observed_raw.clone(),
        })
        .collect();

    let receipt = step.receipt.as_ref().map(|r| ReceiptDto {
        exit_code: r.exit_code,
        duration_ms: r.duration_ms,
        stdout: r.stdout.clone(),
        stderr: r.stderr.clone(),
    });

    let stabilization_polls = step
        .stabilization_polls
        .iter()
        .map(|p| StabilizationPollDto {
            target: p.target.clone(),
            attempt: p.attempt as u32,
            elapsed_ms: p.elapsed_ms,
            exit_code: p.exit_code,
            output_or_error: p.output_or_error.clone(),
        })
        .collect();

    let adapter_error = step
        .adapter_error
        .as_ref()
        .map(|e| format!("[{}] {}", e.phase, e.error));

    let failure_signature = if doc.trace.failing_step == Some(step.index) {
        doc.failure_signature().map(|s| s.to_string())
    } else {
        None
    };

    StepDetailDto {
        index: step.index as u32,
        cli_command: step.cli_command.clone(),
        verdict: step.verdict.label().to_string(),
        command_outcome: step.command_outcome.short_label(),
        expected_outcome: step.expected_outcome.to_string(),
        command_time: step.command_time.format_human(),
        total_step_time: step.total_step_time.format_human(),
        failure_signature,
        adapter_error,
        explanations,
        expected_vms,
        has_observation,
        no_observation_reason,
        observed_vms,
        expected_snapshots,
        observed_snapshots,
        receipt,
        stabilization_polls,
    }
}

fn collect_mismatched_snaps(mismatches: &[multipass_pbt::model::Mismatch]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for m in mismatches {
        if matches!(
            m.kind,
            MismatchKind::SnapshotMetadata | MismatchKind::SnapshotChildrenTree
        ) && let (Some(open), Some(close)) = (m.subject.find('['), m.subject.find("]."))
        {
            let inside = &m.subject[open + 1..close];
            if let Some((_, snap)) = inside.split_once('.') {
                out.insert(snap.to_string());
            }
        }
    }
    out
}

fn to_shrink_summary_dto(summary: &multipass_pbt::shrink::ShrinkSummary) -> ShrinkSummaryDto {
    let _unused: BTreeMap<String, usize> = BTreeMap::new();
    ShrinkSummaryDto {
        original_action_count: summary.original_action_count as u32,
        baseline_action_count: summary.baseline_action_count.map(|n| n as u32),
        final_action_count: summary.final_action_count.map(|n| n as u32),
        replays_used: summary.replays_used as u32,
        max_replays: summary.max_replays as u32,
        cancelled: summary.cancelled,
        passes: summary
            .passes
            .iter()
            .map(|p| ShrinkPassStatDto {
                pass_name: p.pass_name.clone(),
                candidates_considered: p.candidates_considered as u32,
                candidates_rejected_offline: p.candidates_rejected_offline as u32,
                candidates_skipped_duplicate: p.candidates_skipped_duplicate as u32,
                replays_executed: p.replays_executed as u32,
                reductions_accepted: p.reductions_accepted as u32,
                steps_after_pass: p.steps_after_pass as u32,
            })
            .collect(),
    }
}

fn parse_strategy(strategy: &str) -> Result<ExplorationStrategy, String> {
    match strategy {
        "coverage_guided" | "CoverageGuided" => Ok(ExplorationStrategy::CoverageGuided),
        "balanced" | "Balanced" => Ok(ExplorationStrategy::Balanced),
        other => Err(format!("unknown exploration strategy `{other}`")),
    }
}

fn validate_model_config(cfg: &ModelConfig) -> Result<(), String> {
    if cfg.pinned_image.trim().is_empty() {
        return Err("pinned_image must not be empty".to_string());
    }
    cfg.validate().map_err(|e| e.to_string())
}

fn to_model_config_dto(cfg: &ModelConfig) -> ModelConfigDto {
    let validation_error = validate_model_config(cfg).err();
    ModelConfigDto {
        pinned_image: cfg.pinned_image.clone(),
        max_instances: cfg.max_instances as u32,
        max_running_instances: cfg.max_running_instances as u32,
        min_cpus: cfg.min_cpus,
        max_cpus: cfg.max_cpus,
        min_memory_mib: cfg.min_memory_mib as u32,
        max_memory_mib: cfg.max_memory_mib as u32,
        min_disk_mib: cfg.min_disk_mib as u32,
        max_disk_mib: cfg.max_disk_mib as u32,
        resource_step_mib: cfg.resource_step_mib as u32,
        max_snapshots_per_vm: cfg.max_snapshots_per_vm as u32,
        enable_multi_target: cfg.enable_multi_target,
        supports_suspend: cfg.supports_suspend,
        supports_snapshots: cfg.supports_snapshots,
        include_idempotent: cfg.include_idempotent,
        include_negative: cfg.include_negative,
        validation_error,
    }
}

fn from_model_config_dto(dto: &ModelConfigDto) -> ModelConfig {
    ModelConfig {
        pinned_image: dto.pinned_image.clone(),
        max_instances: dto.max_instances as usize,
        max_running_instances: dto.max_running_instances as usize,
        min_cpus: dto.min_cpus,
        max_cpus: dto.max_cpus,
        min_memory_mib: u64::from(dto.min_memory_mib),
        max_memory_mib: u64::from(dto.max_memory_mib),
        min_disk_mib: u64::from(dto.min_disk_mib),
        max_disk_mib: u64::from(dto.max_disk_mib),
        resource_step_mib: u64::from(dto.resource_step_mib),
        max_snapshots_per_vm: dto.max_snapshots_per_vm as usize,
        enable_multi_target: dto.enable_multi_target,
        supports_suspend: dto.supports_suspend,
        supports_snapshots: dto.supports_snapshots,
        include_idempotent: dto.include_idempotent,
        include_negative: dto.include_negative,
    }
}

fn state_to_lifecycle_and_snapshots(
    state: &MultipassState,
) -> (Vec<LifecycleVmDto>, Vec<SnapshotNodeDto>) {
    let vms: Vec<LifecycleVmDto> = state
        .vms
        .iter()
        .map(|(name, vm)| LifecycleVmDto {
            name: name.clone(),
            state: format!("{:?}", vm.lifecycle),
        })
        .chain(state.deleted_vms.iter().map(|name| LifecycleVmDto {
            name: name.clone(),
            state: "Absent".to_string(),
        }))
        .collect();

    let mut snapshots = Vec::new();
    for (vm_name, vm) in &state.vms {
        for (snap_name, snap) in &vm.snapshots {
            snapshots.push(SnapshotNodeDto {
                vm_name: vm_name.clone(),
                name: snap_name.clone(),
                parent: snap.parent.clone(),
                is_model_head: vm.head_snapshot.as_deref() == Some(snap_name.as_str()),
                is_mismatched: false,
            });
        }
    }
    (vms, snapshots)
}

fn to_action_spec_dto(action: &MultipassAction) -> ActionSpecDto {
    let mut dto = ActionSpecDto {
        family: String::new(),
        vm: String::new(),
        destination_name: None,
        target_all: false,
        target_names: Vec::new(),
        cpus: 1,
        memory_mib: 768,
        disk_mib: 5120,
        force: false,
        running_only: false,
        snapshot_name: None,
        comment: None,
        restart: false,
        destructive: false,
    };
    let set_selector = |dto: &mut ActionSpecDto, targets: &TargetSelector| match targets {
        TargetSelector::All => {
            dto.target_all = true;
            dto.target_names.clear();
        }
        TargetSelector::Names(names) => {
            dto.target_all = false;
            dto.target_names = names.clone();
        }
    };

    match action {
        MultipassAction::Launch { vm, spec } => {
            dto.family = "launch".to_string();
            dto.vm = vm.clone();
            dto.cpus = spec.cpus;
            dto.memory_mib = spec.memory_mib as u32;
            dto.disk_mib = spec.disk_mib as u32;
        }
        MultipassAction::Clone { source, name } => {
            dto.family = "clone".to_string();
            dto.vm = source.clone();
            dto.destination_name = name.clone();
        }
        MultipassAction::Start { targets } => {
            dto.family = "start".to_string();
            set_selector(&mut dto, targets);
        }
        MultipassAction::Stop { targets, force } => {
            dto.family = "stop".to_string();
            set_selector(&mut dto, targets);
            dto.force = *force;
        }
        MultipassAction::Suspend { targets } => {
            dto.family = "suspend".to_string();
            set_selector(&mut dto, targets);
        }
        MultipassAction::Restart {
            targets,
            running_only,
        } => {
            dto.family = "restart".to_string();
            set_selector(&mut dto, targets);
            dto.running_only = *running_only;
        }
        MultipassAction::DeleteInstances { targets, force } => {
            dto.family = "delete_instances".to_string();
            set_selector(&mut dto, targets);
            dto.force = *force;
        }
        MultipassAction::DeleteSnapshot {
            vm,
            snapshot,
            force,
        } => {
            dto.family = "delete_snapshot".to_string();
            dto.vm = vm.clone();
            dto.snapshot_name = Some(snapshot.clone());
            dto.force = *force;
        }
        MultipassAction::Snapshot {
            vm,
            name,
            comment,
            restart,
        } => {
            dto.family = "snapshot".to_string();
            dto.vm = vm.clone();
            dto.snapshot_name = name.clone();
            dto.comment = comment.clone();
            dto.restart = *restart;
        }
        MultipassAction::Restore {
            vm,
            snapshot,
            destructive,
        } => {
            dto.family = "restore".to_string();
            dto.vm = vm.clone();
            dto.snapshot_name = Some(snapshot.clone());
            dto.destructive = *destructive;
        }
    }
    dto
}

fn from_action_spec_dto(dto: &ActionSpecDto) -> Result<MultipassAction, String> {
    let parse_selector = || -> Result<TargetSelector, String> {
        if dto.target_all {
            Ok(TargetSelector::All)
        } else {
            let names: Vec<String> = dto
                .target_names
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if names.is_empty() {
                Err("at least one target VM name is required (or select --all)".to_string())
            } else {
                Ok(TargetSelector::Names(names))
            }
        }
    };

    match dto.family.as_str() {
        "launch" => Ok(MultipassAction::Launch {
            vm: dto.vm.trim().to_string(),
            spec: ResourceSpec {
                cpus: dto.cpus,
                memory_mib: u64::from(dto.memory_mib),
                disk_mib: u64::from(dto.disk_mib),
            },
        }),
        "clone" => Ok(MultipassAction::Clone {
            source: dto.vm.trim().to_string(),
            name: dto
                .destination_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        }),
        "start" => Ok(MultipassAction::Start {
            targets: parse_selector()?,
        }),
        "stop" => Ok(MultipassAction::Stop {
            targets: parse_selector()?,
            force: dto.force,
        }),
        "suspend" => Ok(MultipassAction::Suspend {
            targets: parse_selector()?,
        }),
        "restart" => Ok(MultipassAction::Restart {
            targets: parse_selector()?,
            running_only: dto.running_only,
        }),
        "delete_instances" | "delete-instance" => Ok(MultipassAction::DeleteInstances {
            targets: parse_selector()?,
            force: dto.force,
        }),
        "delete_snapshot" | "delete-snapshot" => {
            let snapshot = dto
                .snapshot_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "snapshot name is required".to_string())?
                .to_string();
            Ok(MultipassAction::DeleteSnapshot {
                vm: dto.vm.trim().to_string(),
                snapshot,
                force: dto.force,
            })
        }
        "snapshot" => Ok(MultipassAction::Snapshot {
            vm: dto.vm.trim().to_string(),
            name: dto
                .snapshot_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            comment: dto
                .comment
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            restart: dto.restart,
        }),
        "restore" => {
            let snapshot = dto
                .snapshot_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "snapshot name is required".to_string())?
                .to_string();
            Ok(MultipassAction::Restore {
                vm: dto.vm.trim().to_string(),
                snapshot,
                destructive: dto.destructive,
            })
        }
        other => Err(format!("unknown action family `{other}`")),
    }
}

fn parse_execution_mode(mode: &str, repeat_count: usize) -> Result<ExecutionMode, String> {
    match mode {
        "run_once" | "RunOnce" => Ok(ExecutionMode::RunOnce),
        "repeat_n" | "RepeatNTimes" => Ok(ExecutionMode::RepeatNTimes {
            count: repeat_count.max(1),
        }),
        other => Err(format!("unknown execution mode `{other}`")),
    }
}

fn parse_on_failure(policy: &str) -> Result<OnFailurePolicy, String> {
    match policy {
        "stop_session" | "StopSession" => Ok(OnFailurePolicy::StopSession),
        "continue_next" | "ContinueNext" => Ok(OnFailurePolicy::ContinueNext),
        other => Err(format!("unknown on_failure policy `{other}`")),
    }
}

fn parse_cleanup_policy(policy: &str) -> Result<CleanupPolicy, String> {
    match policy {
        "always" | "Always" => Ok(CleanupPolicy::Always),
        "on_success_only" | "OnSuccessOnly" => Ok(CleanupPolicy::OnSuccessOnly),
        "never" | "Never" => Ok(CleanupPolicy::Never),
        other => Err(format!("unknown cleanup policy `{other}`")),
    }
}
