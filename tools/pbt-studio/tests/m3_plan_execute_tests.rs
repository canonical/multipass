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

use multipass_pbt::adapter::SimulatorFault;
use multipass_pbt::generation::ExplorationStrategy;
use multipass_pbt::model::{
    ExpectedOutcome, ModelConfig, MultipassAction, RejectionKind, TargetSelector,
};
use multipass_pbt::runner::CleanupPolicy;
use multipass_pbt::trace::{ScenarioWeights, TraceStatus};
use multipass_pbt_studio::engine::plan::{PlanStepStatus, TestPlan};
use multipass_pbt_studio::engine::worker::{
    ExecutablePlanItem, ExecutionMode, OnFailurePolicy, StudioWorker, WorkerCommand,
    WorkerTerminalEvent,
};
use multipass_pbt_studio::ui::{StudioApp, StudioStage};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn manual_plan_distinguishes_illegal_steps_from_changed_predictions_and_clears_edited_provenance() {
    let cfg = ModelConfig {
        max_instances: 1,
        max_running_instances: 1,
        ..Default::default()
    };

    // 1. Removing a `launch` turns a later `stop` from `Success` into legal `MissingInstance`.
    let mut plan = TestPlan::new();
    let specs = TestPlan::build_independent_specs(
        2026,
        1,
        4,
        ExplorationStrategy::CoverageGuided,
        ScenarioWeights::default(),
        &cfg,
    );
    plan.generate_suite(&specs).expect("generate 1 test");
    assert!(plan.tests[0].generation.is_some());
    assert!(plan.tests[0].edited_from_generation.is_none());

    // Build a deterministic 2-step trace (launch vm1 -> stop vm1), import it, then delete launch.
    let trace = multipass_pbt::trace::TraceArtifact::new_planned(
        cfg.clone(),
        vec![
            MultipassAction::Launch {
                vm: "vm1".into(),
                spec: cfg.min_valid_spec(),
            },
            MultipassAction::Stop {
                targets: TargetSelector::Names(vec!["vm1".into()]),
                force: false,
            },
        ],
        plan.tests[0].generation.clone(),
    )
    .expect("planned trace");
    let idx = plan.add_from_trace("launch-then-stop", &trace);
    assert!(plan.tests[idx].generation.is_some());

    // Delete step 0 (`launch vm1`):
    // - `generation` MUST be cleared and moved to `edited_from_generation`,
    // - step 0 (`stop vm1`) stays LEGAL, but its prediction changed from Success -> MissingInstance!
    plan.tests[idx].remove_action(0);
    assert!(plan.tests[idx].generation.is_none());
    assert!(plan.tests[idx].edited_from_generation.is_some());
    assert!(
        plan.tests[idx]
            .to_planned_trace()
            .unwrap()
            .generation
            .is_none()
    );

    let eval = plan.tests[idx].evaluate();
    assert!(
        eval.is_valid(),
        "stop on missing VM is legal negative action"
    );
    assert_eq!(eval.changed_prediction_steps, vec![0]);
    assert_eq!(
        eval.steps[0].status,
        PlanStepStatus::Legal {
            prediction_changed: Some((
                ExpectedOutcome::Success,
                ExpectedOutcome::Rejected(RejectionKind::MissingInstance),
            ))
        }
    );

    // 2. Launching a 2nd VM when `max_instances == 1` triggers `first_invalid_step`.
    let m_idx = plan.add_manual_test("cap-violation", cfg.clone());
    plan.tests[m_idx].append_action(MultipassAction::Launch {
        vm: "vm1".into(),
        spec: cfg.min_valid_spec(),
    });
    plan.tests[m_idx].append_action(MultipassAction::Launch {
        vm: "vm2".into(),
        spec: cfg.min_valid_spec(),
    });
    let cap_eval = plan.tests[m_idx].evaluate();
    assert!(!cap_eval.is_valid());
    let (bad_idx, reason) = cap_eval.first_invalid_step.expect("must pinpoint step 1");
    assert_eq!(bad_idx, 1);
    assert!(!reason.is_empty());

    // Truncating from the first invalid step restores validity.
    plan.tests[m_idx].truncate_from(bad_idx);
    assert!(plan.tests[m_idx].evaluate().is_valid());
}

#[test]
fn generated_suite_preserves_independent_per_case_seeds_with_readonly_aggregated_coverage() {
    let cfg = ModelConfig::default();
    let specs = TestPlan::build_independent_specs(
        777,
        2,
        10,
        ExplorationStrategy::CoverageGuided,
        ScenarioWeights::default(),
        &cfg,
    );

    let mut suite_plan = TestPlan::new();
    let summary = suite_plan.generate_suite(&specs).expect("generate suite");
    assert_eq!(summary.generated_count, 2);
    assert!(summary.unique_atoms_covered > 0);

    // Generating case #2 completely alone MUST yield the exact same actions as inside the suite.
    let mut solo_plan = TestPlan::new();
    solo_plan
        .generate_suite(&specs[1..2])
        .expect("generate solo case 2");
    assert_eq!(suite_plan.tests[1].actions, solo_plan.tests[0].actions);
    assert_eq!(
        suite_plan.tests[1].generation.as_ref().map(|g| g.seed),
        solo_plan.tests[0].generation.as_ref().map(|g| g.seed)
    );
}

#[test]
fn run_once_and_repeat_n_times_execute_via_worker_and_render_all_stages() {
    let cfg = ModelConfig::default();
    let items = vec![
        ExecutablePlanItem {
            name: "t1".to_string(),
            config: cfg.clone(),
            actions: vec![MultipassAction::Launch {
                vm: "vm1".into(),
                spec: cfg.min_valid_spec(),
            }],
            generation: None,
        },
        ExecutablePlanItem {
            name: "t2".to_string(),
            config: cfg.clone(),
            actions: vec![
                MultipassAction::Launch {
                    vm: "vm1".into(),
                    spec: cfg.min_valid_spec(),
                },
                MultipassAction::Stop {
                    targets: TargetSelector::Names(vec!["vm1".into()]),
                    force: true,
                },
            ],
            generation: None,
        },
    ];

    let worker = StudioWorker::spawn(Arc::new(|| {}));

    // 1. Repeat 2x on clean simulator -> 4 passing runs.
    worker
        .submit(WorkerCommand::RunPlanInSimulator {
            tests: items.clone(),
            mode: ExecutionMode::RepeatNTimes { count: 2 },
            on_failure: OnFailurePolicy::StopSession,
            fault: None,
            cleanup_policy: CleanupPolicy::Always,
            pacing_delay_ms: 0,
        })
        .expect("submit repeat 2x");

    let mut runs = Vec::new();
    loop {
        let ev = worker
            .recv_terminal_timeout(Duration::from_secs(10))
            .expect("terminal event");
        match ev {
            WorkerTerminalEvent::PlanRunFinished { trace, .. } => {
                assert_eq!(trace.status, TraceStatus::Passed);
                runs.push(trace);
            }
            WorkerTerminalEvent::PlanSessionCompleted {
                runs_executed,
                stopped_by_user,
                stopped_by_failure,
                ..
            } => {
                assert_eq!(runs_executed, 4);
                assert!(!stopped_by_user);
                assert!(!stopped_by_failure);
                break;
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert_eq!(runs.len(), 4);

    // 2. Run with fault + StopSession -> stops after t2 fails on cycle 1 (2 runs executed, not 4).
    worker
        .submit(WorkerCommand::RunPlanInSimulator {
            tests: items,
            mode: ExecutionMode::RepeatNTimes { count: 2 },
            on_failure: OnFailurePolicy::StopSession,
            fault: Some(SimulatorFault::SilentForceStopFailureOnRunning),
            cleanup_policy: CleanupPolicy::Always,
            pacing_delay_ms: 0,
        })
        .expect("submit faulty repeat");

    let mut statuses = Vec::new();
    loop {
        let ev = worker
            .recv_terminal_timeout(Duration::from_secs(10))
            .expect("terminal event");
        match ev {
            WorkerTerminalEvent::PlanRunFinished { trace, .. } => {
                statuses.push(trace.status);
            }
            WorkerTerminalEvent::PlanSessionCompleted {
                runs_executed,
                stopped_by_failure,
                ..
            } => {
                assert_eq!(runs_executed, 2);
                assert!(stopped_by_failure);
                break;
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert_eq!(statuses, vec![TraceStatus::Passed, TraceStatus::Failed]);

    // 3. Headless egui smoke test across all 3 stages (Plan, Execute, Results).
    let ctx = egui::Context::default();
    let mut app = StudioApp::new(None);
    let raw_input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::Vec2::new(1440.0, 900.0),
        )),
        ..Default::default()
    };
    for stage in [
        StudioStage::Plan,
        StudioStage::Execute,
        StudioStage::Results,
        StudioStage::Options,
    ] {
        app.stage = stage;
        let out = ctx.run(raw_input.clone(), |ctx| app.render_ui(ctx));
        assert!(!out.shapes.is_empty());
    }
}
