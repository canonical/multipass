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

#![cfg(feature = "egui-ui")]

use multipass_pbt::adapter::{AdapterError, SimulatedAdapter};
use multipass_pbt::model::{
    CommandFamily, ExpectedOutcome, MismatchKind, ModelConfig, MultipassAction, MultipassState,
    RejectionKind, TargetSelector,
};
use multipass_pbt::runner::{CleanupPolicy, RunnerOptions, TestRunner};
use multipass_pbt::trace::{
    ExecutedStepTrace, ExecutionPhase, PhaseAdapterError, TraceArtifact, TraceStatus,
};
use multipass_pbt_studio::engine::diagnostics::{
    CommandOutcomeView, ObservedStateView, StepVerdict, TimingDisplay, TraceDocument,
    generate_restore_stale_head_fixture,
};
use multipass_pbt_studio::ui::StudioApp;
use std::sync::Arc;

#[test]
fn restore_stale_head_explains_parent_mismatch_without_raw_json() {
    let fixture = generate_restore_stale_head_fixture();
    let tmp = std::env::temp_dir().join("pbt_studio_m1_restore_stale_head.json");
    fixture.save(&tmp).expect("save v1 fixture");

    let doc = TraceDocument::load_from_path(&tmp).expect("load v1 fixture");
    let _ = std::fs::remove_file(&tmp);

    assert_eq!(doc.status(), TraceStatus::Failed);
    assert_eq!(doc.default_selected_step(), Some(5));
    assert_eq!(doc.steps.len(), 7);

    // Step 5: `snapshot vm1 --name s3` failed verification even though the CLI command succeeded.
    let fail_step = &doc.steps[5];
    assert_eq!(fail_step.verdict, StepVerdict::Failed);
    assert_eq!(fail_step.command_outcome, CommandOutcomeView::Succeeded);
    assert!(matches!(fail_step.command_time, TimingDisplay::Recorded(_)));
    assert!(matches!(
        fail_step.total_step_time,
        TimingDisplay::Recorded(_)
    ));
    assert!(matches!(fail_step.observed, ObservedStateView::Present(_)));

    // Legacy v1 JSON (lacking `step_duration_ms`/`observation_duration_ms`) must show "not recorded".
    let mut legacy_json: serde_json::Value =
        serde_json::to_value(&fixture).expect("serialize fixture");
    if let Some(steps) = legacy_json.get_mut("steps").and_then(|v| v.as_array_mut()) {
        for s in steps {
            if let Some(obj) = s.as_object_mut() {
                obj.remove("step_duration_ms");
                obj.remove("observation_duration_ms");
            }
        }
    }
    let legacy_trace: TraceArtifact =
        serde_json::from_value(legacy_json).expect("deserialize legacy v1 trace");
    let legacy_doc = TraceDocument::from_trace(Arc::new(legacy_trace), "legacy-v1", None);
    assert_eq!(
        legacy_doc.steps[5].total_step_time,
        TimingDisplay::NotRecorded
    );
    assert_eq!(
        legacy_doc.steps[5].total_step_time.format_human(),
        "not recorded"
    );
    assert_eq!(legacy_doc.timing_table.total_step_time_sum_ms, None);

    // Plain-English diagnosis identifies expected parent `s1` vs. observed `s2` (not an observed head),
    // deduplicating short/detailed snapshot sources and labeling stale head as an inference.
    let parent_exp = fail_step
        .explanations
        .iter()
        .find(|e| e.kind == MismatchKind::SnapshotMetadata)
        .expect("must have SnapshotMetadata explanation");
    assert_eq!(
        parent_exp.headline,
        "Snapshot `s3` on `vm1`: expected parent `s1`, observed `s2`."
    );
    assert_eq!(parent_exp.sources.len(), 2);
    let inferred = parent_exp
        .inferred_cause
        .as_deref()
        .expect("should include inferred cause after prior restore");
    assert!(inferred.contains("Inferred cause"));

    // Step 6 (`start vm1`) was not executed because the test stopped on Step 5 failure.
    let tail_step = &doc.steps[6];
    assert_eq!(tail_step.verdict, StepVerdict::NotExecuted);
    assert_eq!(tail_step.command_outcome, CommandOutcomeView::NotExecuted);
    assert_eq!(tail_step.command_time, TimingDisplay::NotRecorded);
    match &tail_step.observed {
        ObservedStateView::NoObservation { reason } => {
            assert!(reason.contains("step #5"), "unexpected reason: {reason}");
        }
        ObservedStateView::Present(_) => panic!("unexecuted step must never show observed state"),
    }

    // Command timing table tracks executed commands (6 executed, 5 passed, 1 failed).
    assert_eq!(doc.timing_table.total_executed_commands, 6);
    assert_eq!(doc.timing_table.total_passed_steps, 5);
    assert_eq!(doc.timing_table.total_failed_steps, 1);
    assert!(doc.timing_table.total_step_time_sum_ms.is_some());
    let snap_row = doc
        .timing_table
        .rows
        .iter()
        .find(|r| r.family == CommandFamily::Snapshot)
        .expect("snapshot row present");
    assert_eq!(snap_row.executions, 3);
    assert_eq!(snap_row.passed, 2);
    assert_eq!(snap_row.failed, 1);
}

#[test]
fn expected_rejection_separates_outcome_from_passed_verdict() {
    let config = ModelConfig::default();
    let actions = vec![MultipassAction::Stop {
        targets: TargetSelector::Names(vec!["vm-missing".to_string()]),
        force: false,
    }];
    let mut sim = SimulatedAdapter::new(None);
    let trace = TestRunner::run_actions(
        &mut sim,
        &config,
        &actions,
        &RunnerOptions {
            cleanup_policy: CleanupPolicy::Always,
            generation: None,
        },
    )
    .expect("run negative test");

    let doc = TraceDocument::from_trace(Arc::new(trace), "negative-pass", None);
    assert_eq!(doc.status(), TraceStatus::Passed);
    let step = &doc.steps[0];
    assert_eq!(step.verdict, StepVerdict::Passed);
    assert_eq!(
        step.command_outcome,
        CommandOutcomeView::ExpectedRejection(RejectionKind::MissingInstance)
    );
    assert!(step.command_outcome.short_label().contains("expected"));
    assert_eq!(doc.timing_table.total_passed_steps, 1);
    assert_eq!(doc.timing_table.total_expected_rejections, 1);
    assert_eq!(doc.timing_table.total_failed_steps, 0);
}

#[test]
fn planned_trace_and_infra_error_never_present_predicted_as_observed() {
    let config = ModelConfig::default();
    let action = MultipassAction::Stop {
        targets: TargetSelector::Names(vec!["vm1".to_string()]),
        force: false,
    };

    // 1. Planned-only trace.
    let planned =
        TraceArtifact::new_planned(config.clone(), vec![action.clone()], None).expect("planned");
    let planned_doc = TraceDocument::from_trace(Arc::new(planned), "planned", None);
    assert_eq!(planned_doc.steps[0].verdict, StepVerdict::NotExecuted);
    assert!(matches!(
        planned_doc.steps[0].observed,
        ObservedStateView::NoObservation { .. }
    ));

    // 2. StepMutation infrastructure error (no receipt, no observation).
    let mut infra = TraceArtifact::new_planned(config, vec![action.clone()], None).expect("infra");
    infra.status = TraceStatus::InfrastructureError;
    infra.failing_step = Some(0);
    infra.steps.push(ExecutedStepTrace {
        index: 0,
        action,
        cli_args: vec!["stop".to_string(), "vm1".to_string()],
        expected_outcome: ExpectedOutcome::Rejected(RejectionKind::MissingInstance),
        expected_state: MultipassState::new(),
        receipt: None,
        observation: None,
        stabilization_polls: Vec::new(),
        mismatches: Vec::new(),
        adapter_error: Some(PhaseAdapterError {
            phase: ExecutionPhase::StepMutation,
            error: AdapterError::DaemonUnreachable {
                command: "multipass stop vm1".to_string(),
                stderr: "socket closed".to_string(),
            },
        }),
        passed: false,
        observation_duration_ms: None,
        step_duration_ms: None,
    });
    let infra_doc = TraceDocument::from_trace(Arc::new(infra), "infra", None);
    assert_eq!(infra_doc.steps[0].verdict, StepVerdict::InfraError);
    assert_eq!(infra_doc.steps[0].command_time, TimingDisplay::NotRecorded);
    match &infra_doc.steps[0].observed {
        ObservedStateView::NoObservation { reason } => {
            assert!(
                reason.contains("StepMutation"),
                "unexpected reason: {reason}"
            );
        }
        ObservedStateView::Present(_) => panic!("infra error step must not show observed state"),
    }
}

#[test]
fn egui_results_view_renders_restore_stale_head_headlessly() {
    let ctx = egui::Context::default();
    let mut app = StudioApp::new(None);
    app.results.load_sample_restore_stale_head();
    assert_eq!(app.results.selected_step, Some(5));

    let raw_input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::Vec2::new(1440.0, 900.0),
        )),
        ..Default::default()
    };

    // Render frame on failing Step 5 (with Snapshot Ancestry DAGs & Failure Diagnosis).
    let out1 = ctx.run(raw_input.clone(), |ctx| {
        app.render_ui(ctx);
    });
    assert!(!out1.shapes.is_empty());

    // Render frame on unexecuted Step 6 (verifying "No observation recorded" path).
    app.results.selected_step = Some(6);
    let out2 = ctx.run(raw_input, |ctx| {
        app.render_ui(ctx);
    });
    assert!(!out2.shapes.is_empty());
}

#[test]
fn preflight_setup_error_shows_phase_marks_all_not_executed_and_disables_shrink() {
    let config = ModelConfig::default();
    let actions = vec![
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm1".to_string()]),
            force: false,
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm1".to_string()]),
        },
    ];
    let mut trace = TraceArtifact::new_planned(config, actions, None).expect("planned");
    let err = AdapterError::DaemonUnreachable {
        command: "multipass version".to_string(),
        stderr: "cannot connect to multipassd socket".to_string(),
    };
    trace.status = TraceStatus::InfrastructureError;
    trace.failing_step = None;
    trace.failure_signature = Some(multipass_pbt::trace::FailureSignature::from_adapter_error(
        ExecutionPhase::Preflight,
        &err,
    ));
    trace.setup_error = Some(PhaseAdapterError {
        phase: ExecutionPhase::Preflight,
        error: err,
    });

    let doc = TraceDocument::from_trace(Arc::new(trace), "preflight-unreachable", None);
    assert_eq!(doc.status(), TraceStatus::InfrastructureError);
    let setup = doc.setup_error().expect("setup_error must be surfaced");
    assert_eq!(setup.phase, ExecutionPhase::Preflight);
    assert!(setup.error.to_string().contains("multipassd socket"));

    // All actions must be marked NotExecuted with NoObservation.
    assert_eq!(doc.steps.len(), 2);
    for step in &doc.steps {
        assert_eq!(step.verdict, StepVerdict::NotExecuted);
        assert_eq!(step.command_outcome, CommandOutcomeView::NotExecuted);
        assert!(matches!(
            step.observed,
            ObservedStateView::NoObservation { .. }
        ));
    }

    // Shrinking must be disabled with a clear reason naming the phase.
    let shrink_err = doc
        .shrink_eligibility()
        .expect_err("0-step setup failure must disable shrinking");
    assert!(
        shrink_err.contains("Preflight"),
        "unexpected reason: {shrink_err}"
    );

    // Verify egui renders the setup failure banner cleanly without panicking.
    let ctx = egui::Context::default();
    let mut app = StudioApp::new(None);
    app.results.load_document(doc);
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(1440.0, 900.0),
            )),
            ..Default::default()
        },
        |ctx| app.render_ui(ctx),
    );
    assert!(!out.shapes.is_empty());
}
