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

use multipass_pbt::adapter::{SimulatedAdapter, SimulatorFault};
use multipass_pbt::model::{ModelConfig, MultipassAction, ResourceSpec, TargetSelector};
use multipass_pbt::runner::{CleanupPolicy, RunnerOptions, TestRunner};
use multipass_pbt::shrink::ShrinkConfig;
use multipass_pbt::trace::TraceStatus;
use multipass_pbt_studio::engine::diagnostics::TraceDocument;
use multipass_pbt_studio::engine::worker::{
    FaultSelection, ShrinkJobResult, StudioWorker, WorkerCommand, WorkerSubmitError,
    WorkerTerminalEvent,
};
use multipass_pbt_studio::ui::results_view::{ActiveArtifactView, ResultsView};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

fn build_noisy_restore_stale_head_trace() -> Arc<multipass_pbt::trace::TraceArtifact> {
    let config = ModelConfig::default();
    let actions = vec![
        MultipassAction::Launch {
            vm: "vm-noise".to_string(),
            spec: ResourceSpec {
                cpus: 2,
                memory_mib: 1024,
                disk_mib: 10240,
            },
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-noise".to_string()]),
            force: false,
        },
        MultipassAction::Launch {
            vm: "vm-target".to_string(),
            spec: ResourceSpec {
                cpus: 2,
                memory_mib: 1024,
                disk_mib: 10240,
            },
        },
        MultipassAction::Stop {
            targets: TargetSelector::Names(vec!["vm-target".to_string()]),
            force: false,
        },
        MultipassAction::Snapshot {
            vm: "vm-target".to_string(),
            name: Some("s1".to_string()),
            comment: Some("base".to_string()),
            restart: false,
        },
        MultipassAction::Snapshot {
            vm: "vm-target".to_string(),
            name: Some("s2".to_string()),
            comment: Some("child".to_string()),
            restart: false,
        },
        MultipassAction::Restore {
            vm: "vm-target".to_string(),
            snapshot: "s1".to_string(),
            destructive: true,
        },
        MultipassAction::Snapshot {
            vm: "vm-target".to_string(),
            name: Some("s3".to_string()),
            comment: Some("branch".to_string()),
            restart: false,
        },
        MultipassAction::Start {
            targets: TargetSelector::Names(vec!["vm-target".to_string()]),
        },
    ];
    let mut sim = SimulatedAdapter::new(Some(SimulatorFault::RestoreLeavesHeadUnchanged));
    let trace = TestRunner::run_actions(&mut sim, &config, &actions, &RunnerOptions::default())
        .expect("run noisy restore-stale-head trace");
    assert_eq!(trace.status, TraceStatus::Failed);
    assert_eq!(trace.failing_step, Some(7));
    Arc::new(trace)
}

fn resolve_built_pbt_cli_bin() -> PathBuf {
    if let Ok(explicit) = std::env::var("PBT_CLI_BIN") {
        let p = PathBuf::from(explicit);
        assert!(p.exists(), "PBT_CLI_BIN does not exist: {}", p.display());
        return p;
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let pbt_manifest = manifest_dir.join("../pbt/Cargo.toml");
    let target_dir = manifest_dir.join("../pbt/target");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let status = Command::new(&cargo)
        .args(["build", "--manifest-path"])
        .arg(&pbt_manifest)
        .arg("--target-dir")
        .arg(&target_dir)
        .args(["--bin", "multipass-pbt"])
        .status()
        .expect("build multipass-pbt CLI binary");
    assert!(status.success(), "cargo build --bin multipass-pbt failed");
    let bin = target_dir
        .join("debug")
        .join(format!("multipass-pbt{}", std::env::consts::EXE_SUFFIX));
    assert!(
        bin.exists(),
        "expected built multipass-pbt binary at {}",
        bin.display()
    );
    bin
}

#[test]
fn recorded_fault_replay_no_fault_override_shrink_and_cli_round_trip() {
    let original = build_noisy_restore_stale_head_trace();
    let original_sig = original
        .failure_signature
        .clone()
        .expect("original failure signature");

    // Recorded fault defaults to RestoreLeavesHeadUnchanged.
    assert_eq!(
        FaultSelection::Recorded.resolve(&original),
        Some(SimulatorFault::RestoreLeavesHeadUnchanged)
    );

    let worker = StudioWorker::spawn(Arc::new(|| {}));
    let mut view = ResultsView::default();
    view.load_document(TraceDocument::from_trace(
        Arc::clone(&original),
        "noisy-restore-stale-head",
        None,
    ));

    // 1. Default recorded-fault replay reproduces exact signature.
    worker
        .submit(WorkerCommand::ReplayInSimulator {
            trace: Arc::clone(&original),
            fault_selection: FaultSelection::Recorded,
            cleanup_policy: CleanupPolicy::Always,
            pacing_delay_ms: 0,
        })
        .expect("submit recorded-fault replay");
    let ev1 = worker
        .recv_terminal_timeout(Duration::from_secs(10))
        .expect("replay terminal event");
    match &ev1 {
        WorkerTerminalEvent::ReplayFinished {
            resolved_fault,
            trace,
            expected_signature_matched,
            ..
        } => {
            assert_eq!(
                *resolved_fault,
                Some(SimulatorFault::RestoreLeavesHeadUnchanged)
            );
            assert_eq!(*expected_signature_matched, Some(true));
            assert_eq!(trace.failure_signature.as_ref(), Some(&original_sig));
        }
        other => panic!("unexpected event: {other:?}"),
    }
    view.handle_terminal_event(ev1);

    // 2. Explicit NoFault replay passes WITHOUT modifying the original failing artifact.
    worker
        .submit(WorkerCommand::ReplayInSimulator {
            trace: Arc::clone(&original),
            fault_selection: FaultSelection::NoFault,
            cleanup_policy: CleanupPolicy::Always,
            pacing_delay_ms: 0,
        })
        .expect("submit no-fault replay");
    let ev2 = worker
        .recv_terminal_timeout(Duration::from_secs(10))
        .expect("no-fault replay terminal event");
    match &ev2 {
        WorkerTerminalEvent::ReplayFinished {
            resolved_fault,
            trace,
            expected_signature_matched,
            ..
        } => {
            assert_eq!(*resolved_fault, None);
            assert_eq!(trace.status, TraceStatus::Passed);
            assert_eq!(*expected_signature_matched, Some(false));
        }
        other => panic!("unexpected event: {other:?}"),
    }
    view.handle_terminal_event(ev2);
    assert_eq!(view.active_view, ActiveArtifactView::Replay);
    assert_eq!(
        view.original_doc
            .as_ref()
            .expect("original preserved")
            .trace,
        original
    );

    // 3. Shrink in Simulator with Recorded fault reduces 9 -> 6 steps and preserves original.
    worker
        .submit(WorkerCommand::ShrinkInSimulator {
            trace: Arc::clone(&original),
            fault_selection: FaultSelection::Recorded,
            shrink_config: ShrinkConfig::default(),
        })
        .expect("submit shrink");
    let ev3 = worker
        .recv_terminal_timeout(Duration::from_secs(15))
        .expect("shrink terminal event");
    let minimized_trace = match &ev3 {
        WorkerTerminalEvent::ShrinkFinished {
            resolved_fault,
            result,
            ..
        } => match result.as_ref() {
            ShrinkJobResult::Minimized { trace, summary } => {
                assert_eq!(
                    *resolved_fault,
                    Some(SimulatorFault::RestoreLeavesHeadUnchanged)
                );
                assert!(!summary.cancelled);
                assert_eq!(trace.actions.len(), 6);
                assert_eq!(trace.failure_signature.as_ref(), Some(&original_sig));
                Arc::clone(trace)
            }
            other => panic!("expected Minimized, got {other:?}"),
        },
        other => panic!("expected ShrinkFinished, got {other:?}"),
    };
    view.handle_terminal_event(ev3);
    assert_eq!(view.active_view, ActiveArtifactView::Minimized);
    assert_eq!(
        view.original_doc
            .as_ref()
            .expect("original still preserved")
            .trace,
        original
    );

    // 4. Save minimized trace and verify CLI -> Studio -> CLI round-trip with explicit CLI binary.
    let tmp = std::env::temp_dir().join("pbt_studio_m2_minimized.json");
    minimized_trace.save(&tmp).expect("save minimized trace");
    let cli_bin = resolve_built_pbt_cli_bin();
    let output = Command::new(&cli_bin)
        .arg("replay")
        .arg(&tmp)
        .arg("--expect-same-failure")
        .output()
        .expect("run multipass-pbt replay --expect-same-failure");
    let _ = std::fs::remove_file(&tmp);

    assert!(
        output.status.success(),
        "multipass-pbt replay --expect-same-failure failed (exit {:?}):\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
fn single_flight_slot_rejects_concurrent_submit_and_stalled_ui_completes_cleanly() {
    let original = build_noisy_restore_stale_head_trace();
    let worker = StudioWorker::spawn(Arc::new(|| {}));

    // Start a paced replay so the worker stays busy across the second submission.
    let first_id = worker
        .submit(WorkerCommand::ReplayInSimulator {
            trace: Arc::clone(&original),
            fault_selection: FaultSelection::Recorded,
            cleanup_policy: CleanupPolicy::Always,
            pacing_delay_ms: 40,
        })
        .expect("first job accepted");

    // Second submission MUST be rejected immediately at submission time (never queued).
    let second = worker.submit(WorkerCommand::ReplayInSimulator {
        trace: Arc::clone(&original),
        fault_selection: FaultSelection::NoFault,
        cleanup_policy: CleanupPolicy::Always,
        pacing_delay_ms: 0,
    });
    assert_eq!(second, Err(WorkerSubmitError::Busy));

    // Simulate a stalled UI consumer: never read `latest_progress()` while the job runs.
    let ev = worker
        .recv_terminal_timeout(Duration::from_secs(10))
        .expect("first job must finish cleanly even when UI never polls progress");
    match ev {
        WorkerTerminalEvent::ReplayFinished { job_id, .. } => assert_eq!(job_id, first_id),
        other => panic!("unexpected terminal event: {other:?}"),
    }

    // Wait briefly and verify the rejected second job NEVER started after the first released the slot.
    std::thread::sleep(Duration::from_millis(80));
    assert!(!worker.is_busy());
    assert!(worker.latest_progress().is_none());
    assert!(
        worker.drain_terminal_events().is_empty(),
        "rejected second job must never start later"
    );
}
