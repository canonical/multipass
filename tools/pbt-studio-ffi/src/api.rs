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

use crate::coordinator::{CoordinatorCmd, CoordinatorHandle};
use crate::frb_generated::StreamSink;
use flutter_rust_bridge::frb;
use multipass_pbt::adapter::SimulatorFault;
use std::sync::mpsc;

/// Fault selection passed across FFI (`mode` is `"recorded"`, `"none"`, or `"specific"`).
#[derive(Debug, Clone)]
pub struct FaultSelectionDto {
    pub mode: String,
    pub specific_cli_name: Option<String>,
}

impl FaultSelectionDto {
    pub fn recorded() -> Self {
        Self {
            mode: "recorded".to_string(),
            specific_cli_name: None,
        }
    }

    pub fn no_fault() -> Self {
        Self {
            mode: "none".to_string(),
            specific_cli_name: None,
        }
    }

    pub fn specific(cli_name: impl Into<String>) -> Self {
        Self {
            mode: "specific".to_string(),
            specific_cli_name: Some(cli_name.into()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct StepSummaryDto {
    pub index: u32,
    pub cli_command: String,
    pub verdict: String,
    pub command_outcome: String,
    pub command_time: String,
    pub total_step_time: String,
}

#[derive(Debug, Clone)]
pub struct CommandTimingRowDto {
    pub family: String,
    pub executions: u32,
    pub passed: u32,
    pub expected_rejections: u32,
    pub failed: u32,
    pub cmd_avg: String,
    pub cmd_max: String,
    pub total_step_avg: String,
}

#[derive(Debug, Clone)]
pub struct ArtifactSummaryDto {
    pub artifact_id: String,
    pub label: String,
    pub status: String,
    pub action_count: u32,
    pub executed_count: u32,
    pub total_duration_ms: u64,
    pub failing_step: Option<u32>,
    pub default_selected_step: Option<u32>,
    pub recorded_fault: Option<String>,
    pub failure_signature: Option<String>,
    pub setup_error: Option<String>,
    pub shrink_eligible: bool,
    pub shrink_disabled_reason: Option<String>,
    /// Preserved as full-width Rust `u64` (mapped losslessly to Dart `BigInt`).
    pub generation_seed: Option<u64>,
    pub steps: Vec<StepSummaryDto>,
    pub timing_rows: Vec<CommandTimingRowDto>,
}

#[derive(Debug, Clone)]
pub struct MismatchExplanationDto {
    pub kind: String,
    pub headline: String,
    pub inferred_cause: Option<String>,
    pub sources: Vec<String>,
    pub expected_raw: String,
    pub observed_raw: String,
}

#[derive(Debug, Clone)]
pub struct LifecycleVmDto {
    pub name: String,
    pub state: String,
}

#[derive(Debug, Clone)]
pub struct SnapshotNodeDto {
    pub vm_name: String,
    pub name: String,
    pub parent: Option<String>,
    pub is_model_head: bool,
    pub is_mismatched: bool,
}

#[derive(Debug, Clone)]
pub struct ReceiptDto {
    pub exit_code: i32,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone)]
pub struct StabilizationPollDto {
    pub target: String,
    pub attempt: u32,
    pub elapsed_ms: u64,
    pub exit_code: Option<i32>,
    pub output_or_error: String,
}

#[derive(Debug, Clone)]
pub struct StepDetailDto {
    pub index: u32,
    pub cli_command: String,
    pub verdict: String,
    pub command_outcome: String,
    pub expected_outcome: String,
    pub command_time: String,
    pub total_step_time: String,
    pub failure_signature: Option<String>,
    pub adapter_error: Option<String>,
    pub explanations: Vec<MismatchExplanationDto>,
    pub expected_vms: Vec<LifecycleVmDto>,
    pub has_observation: bool,
    pub no_observation_reason: Option<String>,
    pub observed_vms: Vec<LifecycleVmDto>,
    pub expected_snapshots: Vec<SnapshotNodeDto>,
    pub observed_snapshots: Vec<SnapshotNodeDto>,
    pub receipt: Option<ReceiptDto>,
    pub stabilization_polls: Vec<StabilizationPollDto>,
}

#[derive(Debug, Clone)]
pub struct ShrinkPassStatDto {
    pub pass_name: String,
    pub candidates_considered: u32,
    pub candidates_rejected_offline: u32,
    pub candidates_skipped_duplicate: u32,
    pub replays_executed: u32,
    pub reductions_accepted: u32,
    pub steps_after_pass: u32,
}

#[derive(Debug, Clone)]
pub struct ShrinkSummaryDto {
    pub original_action_count: u32,
    pub baseline_action_count: Option<u32>,
    pub final_action_count: Option<u32>,
    pub replays_used: u32,
    pub max_replays: u32,
    pub cancelled: bool,
    pub passes: Vec<ShrinkPassStatDto>,
}

#[derive(Debug, Clone)]
pub struct JobTerminalDto {
    pub job_id: u64,
    pub kind: String,
    pub status: String,
    pub artifact_id: Option<String>,
    pub resolved_fault: Option<String>,
    pub expected_signature_matched: Option<bool>,
    pub shrink_summary: Option<ShrinkSummaryDto>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct JobProgressDto {
    pub job_id: u64,
    pub is_shrink: bool,
    pub phase_label: String,
    pub detail: String,
    pub completed_units: u32,
    pub total_units: u32,
    pub best_shrink_len: Option<u32>,
    pub paused: bool,
    pub stop_requested: bool,
    pub live_stdout_tail: String,
    pub live_stderr_tail: String,
    pub observation_status: Option<String>,
    pub preview_step_index: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct LiveConfirmDto {
    pub confirmation_id: String,
    pub binary_path: String,
    pub operation_summary: String,
    pub budget_summary: String,
    pub warning: String,
    pub plan_revision: u64,
}

#[derive(Debug, Clone)]
pub struct HistoryEntryDto {
    pub run_number: u32,
    pub test_name: String,
    pub cycle: u32,
    pub status: String,
    pub failure_signature: Option<String>,
    pub executed_steps: u32,
    pub total_actions: u32,
    pub total_duration_ms: u64,
    pub artifact_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HistorySnapshotDto {
    pub total_runs: u32,
    pub passed_runs: u32,
    pub failed_runs: u32,
    pub infra_error_runs: u32,
    pub cancelled_runs: u32,
    pub recent_runs: Vec<HistoryEntryDto>,
    pub retained_failures: Vec<HistoryEntryDto>,
}

#[derive(Debug, Clone)]
pub struct StudioEventDto {
    pub progress: Option<JobProgressDto>,
    pub terminal: Option<JobTerminalDto>,
}

/// Editable `ModelConfig` DTO mirrored to/from the Flutter Options screen.
#[derive(Debug, Clone)]
pub struct ModelConfigDto {
    pub pinned_image: String,
    pub max_instances: u32,
    pub max_running_instances: u32,
    pub min_cpus: u32,
    pub max_cpus: u32,
    pub min_memory_mib: u32,
    pub max_memory_mib: u32,
    pub min_disk_mib: u32,
    pub max_disk_mib: u32,
    pub resource_step_mib: u32,
    pub max_snapshots_per_vm: u32,
    pub enable_multi_target: bool,
    pub supports_suspend: bool,
    pub supports_snapshots: bool,
    pub include_idempotent: bool,
    pub include_negative: bool,
    pub validation_error: Option<String>,
}

/// Plain-struct representation of a concrete `MultipassAction` for the Plan editor.
#[derive(Debug, Clone)]
pub struct ActionSpecDto {
    /// `"launch"`, `"clone"`, `"start"`, `"stop"`, `"suspend"`, `"restart"`,
    /// `"delete_instances"`, `"delete_snapshot"`, `"snapshot"`, or `"restore"`.
    pub family: String,
    pub vm: String,
    pub destination_name: Option<String>,
    pub target_all: bool,
    pub target_names: Vec<String>,
    pub cpus: u32,
    pub memory_mib: u32,
    pub disk_mib: u32,
    pub force: bool,
    pub running_only: bool,
    pub snapshot_name: Option<String>,
    pub comment: Option<String>,
    pub restart: bool,
    pub destructive: bool,
}

#[derive(Debug, Clone)]
pub struct PlanStepDto {
    pub index: u32,
    pub family: String,
    pub cli_command: String,
    pub predicted_outcome: String,
    pub is_legal: bool,
    pub illegal_reason: Option<String>,
    pub prediction_changed_from: Option<String>,
    pub action: ActionSpecDto,
    pub predicted_vms: Vec<LifecycleVmDto>,
    pub predicted_snapshots: Vec<SnapshotNodeDto>,
}

#[derive(Debug, Clone)]
pub struct SchemaSuggestionDto {
    pub schema_index: u32,
    pub family: String,
    pub scenario_class: String,
    pub label: String,
    pub cli_command: String,
    pub predicted_outcome: String,
    pub probe_action: ActionSpecDto,
}

#[derive(Debug, Clone)]
pub struct PlannedTestSummaryDto {
    pub id: u64,
    pub index: u32,
    pub name: String,
    pub source: String,
    pub step_count: u32,
    pub is_valid: bool,
    pub first_invalid_step: Option<u32>,
    pub first_invalid_reason: Option<String>,
    pub changed_prediction_count: u32,
    pub generation_seed: Option<u64>,
    pub edited_from_seed: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct PlannedTestDetailDto {
    pub summary: PlannedTestSummaryDto,
    pub config: ModelConfigDto,
    pub steps: Vec<PlanStepDto>,
    pub end_vms: Vec<LifecycleVmDto>,
    pub end_snapshots: Vec<SnapshotNodeDto>,
    pub legal_next_schemas: Vec<SchemaSuggestionDto>,
    pub known_vm_names: Vec<String>,
    pub known_snapshots: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SuiteSummaryDto {
    pub generated_count: u32,
    pub total_steps: u32,
    pub unique_atoms_covered: u32,
    pub target_atoms: u32,
}

#[derive(Debug, Clone)]
pub struct PlanSnapshotDto {
    pub plan_revision: u64,
    pub tests: Vec<PlannedTestSummaryDto>,
    pub selected_test_index: Option<u32>,
    pub selected_test: Option<PlannedTestDetailDto>,
    pub last_suite_summary: Option<SuiteSummaryDto>,
    pub default_config: ModelConfigDto,
}

#[derive(Debug, Clone)]
pub struct ActionPreviewDto {
    pub cli_command: String,
    pub predicted_outcome: String,
    pub is_legal: bool,
    pub illegal_reason: Option<String>,
}

/// Lists all available simulator fault CLI names from the Rust model.
#[frb(sync)]
pub fn list_simulator_faults() -> Vec<String> {
    SimulatorFault::ALL
        .iter()
        .map(|f| f.cli_name().to_string())
        .collect()
}

/// Opaque Rust session handle backed by a single-owner coordinator thread.
#[frb(opaque)]
pub struct StudioSession {
    coord: CoordinatorHandle,
}

impl StudioSession {
    #[frb(sync)]
    pub fn new() -> Self {
        Self {
            coord: CoordinatorHandle::spawn(),
        }
    }

    pub fn open_trace(&self, path: String) -> Result<ArtifactSummaryDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::OpenTrace { path, reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn load_sample_restore_stale_head(&self) -> Result<ArtifactSummaryDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::LoadSampleRestoreStaleHead { reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    /// Generates an offline trace using a full-width Rust `u64` seed (Dart `BigInt`).
    pub fn generate_seeded_trace(
        &self,
        seed: u64,
        steps: u32,
    ) -> Result<ArtifactSummaryDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::GenerateSeededTrace {
            seed,
            steps: steps as usize,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn get_artifact_summary(&self, artifact_id: String) -> Result<ArtifactSummaryDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::GetArtifactSummary {
            artifact_id,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn get_step_detail(
        &self,
        artifact_id: String,
        step_index: u32,
    ) -> Result<StepDetailDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::GetStepDetail {
            artifact_id,
            step_index: step_index as usize,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn save_artifact(&self, artifact_id: String, path: String) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::SaveArtifact {
            artifact_id,
            path,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn start_replay(
        &self,
        artifact_id: String,
        fault_selection: FaultSelectionDto,
        pacing_delay_ms: u64,
    ) -> Result<u64, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::StartReplay {
            artifact_id,
            fault_selection,
            pacing_delay_ms,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn start_shrink(
        &self,
        artifact_id: String,
        fault_selection: FaultSelectionDto,
        max_replays: u32,
    ) -> Result<u64, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::StartShrink {
            artifact_id,
            fault_selection,
            max_replays: max_replays as usize,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn pause_job(&self, job_id: u64) -> Result<bool, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::PauseJob { job_id, reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())
    }

    pub fn resume_job(&self, job_id: u64) -> Result<bool, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::ResumeJob { job_id, reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())
    }

    pub fn stop_job(&self, job_id: u64) -> Result<bool, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::StopJob { job_id, reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())
    }

    /// Recoverable terminal result lookup by `job_id`, even if the job completed before
    /// `subscribe_events` attached or while the UI unsubscribed.
    pub fn get_job_result(&self, job_id: u64) -> Result<Option<JobTerminalDto>, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::GetJobResult { job_id, reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())
    }

    pub fn subscribe_events(&self, sink: StreamSink<StudioEventDto>) -> Result<(), String> {
        self.coord.send(CoordinatorCmd::AttachSink { sink })
    }

    pub fn get_plan_snapshot(
        &self,
        selected_index: Option<u32>,
    ) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::GetPlanSnapshot {
            selected_index: selected_index.map(|i| i as usize),
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn add_manual_test(&self, name: Option<String>) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::AddManualTest { name, reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn import_trace_into_plan(&self, path: String) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::ImportTraceIntoPlan { path, reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn duplicate_planned_test(&self, test_index: u32) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::DuplicatePlannedTest {
            test_index: test_index as usize,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn remove_planned_test(&self, test_index: u32) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::RemovePlannedTest {
            test_index: test_index as usize,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn generate_suite_into_plan(
        &self,
        base_seed: u64,
        count: u32,
        steps_per_test: u32,
        strategy: String,
    ) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::GenerateSuiteIntoPlan {
            base_seed,
            count: count as usize,
            steps_per_test: steps_per_test as usize,
            strategy,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn append_random_schema_action(
        &self,
        test_index: u32,
        schema_index: u32,
    ) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::AppendRandomSchemaAction {
            test_index: test_index as usize,
            schema_index: schema_index as usize,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn append_configured_action(
        &self,
        test_index: u32,
        action: ActionSpecDto,
    ) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::AppendConfiguredAction {
            test_index: test_index as usize,
            action,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn preview_configured_action(
        &self,
        test_index: u32,
        action: ActionSpecDto,
    ) -> Result<ActionPreviewDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::PreviewConfiguredAction {
            test_index: test_index as usize,
            action,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn move_plan_step(
        &self,
        test_index: u32,
        step_index: u32,
        up: bool,
    ) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::MovePlanStep {
            test_index: test_index as usize,
            step_index: step_index as usize,
            up,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn remove_plan_step(
        &self,
        test_index: u32,
        step_index: u32,
    ) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::RemovePlanStep {
            test_index: test_index as usize,
            step_index: step_index as usize,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn save_planned_test(&self, test_index: u32, path: String) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::SavePlannedTest {
            test_index: test_index as usize,
            path,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn get_default_model_config(&self) -> Result<ModelConfigDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::GetDefaultModelConfig { reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn set_default_model_config(
        &self,
        config: ModelConfigDto,
    ) -> Result<ModelConfigDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::SetDefaultModelConfig { config, reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn reset_default_model_config(&self) -> Result<ModelConfigDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::ResetDefaultModelConfig { reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn apply_model_config_to_test(
        &self,
        test_index: u32,
        config: ModelConfigDto,
    ) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::ApplyModelConfigToTest {
            test_index: test_index as usize,
            config,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn apply_model_config_to_all_tests(
        &self,
        config: ModelConfigDto,
    ) -> Result<PlanSnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::ApplyModelConfigToAllTests { config, reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn start_simulator_execute(
        &self,
        mode: String,
        repeat_count: u32,
        on_failure: String,
        fault_selection: FaultSelectionDto,
        pacing_delay_ms: u64,
    ) -> Result<u64, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::StartSimulatorExecute {
            mode,
            repeat_count: repeat_count as usize,
            on_failure,
            fault_selection,
            pacing_delay_ms,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    /// Freezes the exact binary, planned tests, cleanup policy, budget, and `plan_revision`
    /// in Rust and returns single-use confirmation details for the Flutter modal.
    pub fn prepare_live_execute(
        &self,
        binary_path: String,
        mode: String,
        repeat_count: u32,
        on_failure: String,
        cleanup_policy: String,
    ) -> Result<LiveConfirmDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::PrepareLiveExecute {
            binary_path,
            mode,
            repeat_count: repeat_count as usize,
            on_failure,
            cleanup_policy,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    /// Consumes a single-use `confirmation_id`, verifies the plan has not been edited since
    /// preparation, and submits the exact frozen live-CLI operation to `StudioWorker`.
    pub fn confirm_live_execute(&self, confirmation_id: String) -> Result<u64, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::ConfirmLiveExecute {
            confirmation_id,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())?
    }

    pub fn cancel_live_execute(&self, confirmation_id: String) -> Result<bool, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::CancelLiveExecute {
            confirmation_id,
            reply: tx,
        })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())
    }

    pub fn get_history(&self) -> Result<HistorySnapshotDto, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::GetHistory { reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())
    }

    pub fn get_live_progress(&self) -> Result<Option<JobProgressDto>, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord
            .send(CoordinatorCmd::GetLiveProgress { reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())
    }

    /// Explicit asynchronous shutdown: refuses new work, wakes paused jobs, stops the active
    /// worker cleanly after the current command and applicable cleanup, then returns.
    pub fn shutdown(&self) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.coord.send(CoordinatorCmd::Shutdown { reply: tx })?;
        rx.recv()
            .map_err(|_| "coordinator disconnected".to_string())
    }
}

impl Default for StudioSession {
    fn default() -> Self {
        Self::new()
    }
}
