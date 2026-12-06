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

use multipass_pbt::trace::{TraceArtifact, TraceStatus};
use multipass_pbt_studio_ffi::api::{FaultSelectionDto, StudioSession};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

fn wait_for_job_result(
    session: &StudioSession,
    job_id: u64,
) -> multipass_pbt_studio_ffi::api::JobTerminalDto {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(res) = session.get_job_result(job_id).expect("get_job_result") {
            return res;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for job {job_id}");
}

fn resolve_built_pbt_cli_bin() -> PathBuf {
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
    target_dir
        .join("debug")
        .join(format!("multipass-pbt{}", std::env::consts::EXE_SUFFIX))
}

#[test]
fn restore_stale_head_diagnose_recoverable_replay_shrink_and_cli_round_trip() {
    let session = StudioSession::new();
    let sample = session
        .load_sample_restore_stale_head()
        .expect("load sample");
    assert_eq!(sample.status, "Failed");
    assert_eq!(sample.default_selected_step, Some(5));
    assert_eq!(sample.recorded_fault.as_deref(), Some("restore-stale-head"));
    assert!(sample.shrink_eligible);

    // Verify plain-English diagnosis without raw JSON.
    let detail = session
        .get_step_detail(sample.artifact_id.clone(), 5)
        .expect("get step 5 detail");
    assert_eq!(detail.verdict, "FAIL");
    assert_eq!(detail.command_outcome, "Succeeded");
    assert!(
        detail
            .explanations
            .iter()
            .any(|e| e.headline == "Snapshot `s3` on `vm1`: expected parent `s1`, observed `s2`.")
    );

    // 1. Replay WITHOUT attaching any event stream -> must still be recoverable via get_job_result!
    let replay_job = session
        .start_replay(sample.artifact_id.clone(), FaultSelectionDto::recorded(), 0)
        .expect("start replay");
    let replay_res = wait_for_job_result(&session, replay_job);
    assert_eq!(replay_res.expected_signature_matched, Some(true));
    assert_eq!(
        replay_res.resolved_fault.as_deref(),
        Some("restore-stale-head")
    );
    assert!(replay_res.artifact_id.is_some());

    // 2. NoFault override passes without mutating original artifact.
    let clean_job = session
        .start_replay(sample.artifact_id.clone(), FaultSelectionDto::no_fault(), 0)
        .expect("start clean replay");
    let clean_res = wait_for_job_result(&session, clean_job);
    assert_eq!(clean_res.status, "Passed");
    assert_eq!(clean_res.expected_signature_matched, Some(false));
    let still_orig = session
        .get_artifact_summary(sample.artifact_id.clone())
        .expect("original intact");
    assert_eq!(still_orig.status, "Failed");

    // 3. Shrink -> save -> verify CLI accepts with `replay --expect-same-failure`.
    let shrink_job = session
        .start_shrink(
            sample.artifact_id.clone(),
            FaultSelectionDto::recorded(),
            100,
        )
        .expect("start shrink");
    let shrink_res = wait_for_job_result(&session, shrink_job);
    assert_eq!(shrink_res.status, "Minimized");
    let min_id = shrink_res.artifact_id.expect("minimized artifact id");

    let tmp = std::env::temp_dir().join("pbt_studio_ffi_m1_minimized.json");
    session
        .save_artifact(min_id, tmp.display().to_string())
        .expect("save minimized artifact");

    let cli_bin = resolve_built_pbt_cli_bin();
    let out = Command::new(&cli_bin)
        .arg("replay")
        .arg(&tmp)
        .arg("--expect-same-failure")
        .output()
        .expect("run multipass-pbt replay");
    let _ = std::fs::remove_file(&tmp);
    assert!(
        out.status.success(),
        "CLI replay failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    session.shutdown().expect("clean shutdown");
}

#[test]
fn stale_job_stop_never_stops_next_job_and_shutdown_wakes_paused_job() {
    let session = StudioSession::new();
    let sample = session
        .load_sample_restore_stale_head()
        .expect("load sample");

    // Run job A to completion.
    let job_a = session
        .start_replay(sample.artifact_id.clone(), FaultSelectionDto::recorded(), 0)
        .expect("start job A");
    let _ = wait_for_job_result(&session, job_a);

    // Start paced job B, then send a delayed Stop for job A -> must return false & NOT stop job B.
    let job_b = session
        .start_replay(
            sample.artifact_id.clone(),
            FaultSelectionDto::no_fault(),
            60,
        )
        .expect("start job B");
    assert!(
        !session.stop_job(job_a).expect("stale stop"),
        "stale job A stop must return false"
    );

    // Pause job B, then call shutdown() -> must wake paused job B, finish cleanly, and reject new work.
    assert!(session.pause_job(job_b).expect("pause job B"));
    session.shutdown().expect("shutdown wakes paused job B");

    let after_shutdown =
        session.start_replay(sample.artifact_id.clone(), FaultSelectionDto::no_fault(), 0);
    assert!(
        after_shutdown.is_err(),
        "new submission after shutdown must fail"
    );
}

#[test]
fn u64_max_seed_round_trips_losslessly_through_generation_save_and_reload() {
    let session = StudioSession::new();
    let max_seed: u64 = u64::MAX; // 18446744073709551615
    let generated = session
        .generate_seeded_trace(max_seed, 4)
        .expect("generate seeded trace");
    assert_eq!(generated.generation_seed, Some(max_seed));

    let tmp = std::env::temp_dir().join("pbt_studio_ffi_u64_max_seed.json");
    session
        .save_artifact(generated.artifact_id.clone(), tmp.display().to_string())
        .expect("save seeded trace");
    let reloaded = TraceArtifact::load_validated(&tmp).expect("reload trace");
    let _ = std::fs::remove_file(&tmp);

    assert_eq!(reloaded.status, TraceStatus::Planned);
    assert_eq!(
        reloaded.generation.as_ref().map(|g| g.seed),
        Some(18446744073709551615u64)
    );
    session.shutdown().expect("shutdown");
}
