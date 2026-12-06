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

use multipass_pbt_studio_ffi::api::{ActionSpecDto, FaultSelectionDto, StudioSession};
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(unix)]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
fn temp_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pbt_studio_ffi_m3_{name}_{nanos}"));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[cfg(unix)]
fn write_executable(path: &Path, body: &str) {
    fs::write(path, body).expect("write fake cli");
    let mut perms = fs::metadata(path).expect("stat").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod +x");
}

fn wait_for_job(
    session: &StudioSession,
    job_id: u64,
) -> multipass_pbt_studio_ffi::api::JobTerminalDto {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(res) = session.get_job_result(job_id).expect("get_job_result") {
            return res;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for job {job_id}");
}

fn launch_action(vm: &str) -> ActionSpecDto {
    ActionSpecDto {
        family: "launch".to_string(),
        vm: vm.to_string(),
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
    }
}

#[cfg(unix)]
fn stop_action(vm: &str) -> ActionSpecDto {
    ActionSpecDto {
        family: "stop".to_string(),
        vm: String::new(),
        destination_name: None,
        target_all: false,
        target_names: vec![vm.to_string()],
        cpus: 1,
        memory_mib: 768,
        disk_mib: 5120,
        force: false,
        running_only: false,
        snapshot_name: None,
        comment: None,
        restart: false,
        destructive: false,
    }
}

#[cfg(unix)]
#[test]
fn deterministic_latch_fake_cli_streams_stdout_stderr_preserves_raw_receipt_and_hides_obs_and_reset()
 {
    let dir = temp_dir("latch_preview");
    let state_file = dir.join("state.json");
    let latch1 = dir.join("latch1");
    let latch2 = dir.join("latch2");
    let fake_bin = dir.join("fake_multipass.py");

    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, time

STATE = {state:?}
LATCH1 = {latch1:?}
LATCH2 = {latch2:?}

def load_state():
    if os.path.exists(STATE):
        with open(STATE) as f:
            return json.load(f)
    return {{"vms": {{}}}}

def save_state(st):
    with open(STATE, "w") as f:
        json.dump(st, f)

args = sys.argv[1:]
cmd = args[0] if args else ""

if cmd == "version":
    print(json.dumps({{"multipass": "1.16.0-fake", "multipassd": "1.16.0-fake"}}))
    sys.exit(0)

if cmd == "get":
    key = args[1] if len(args) > 1 else ""
    if key == "local.driver":
        print("qemu")
    elif key.endswith(".cpus"):
        print("1")
    elif key.endswith(".memory"):
        print("768.0MiB")
    elif key.endswith(".disk"):
        print("5.0GiB")
    sys.exit(0)

if cmd == "delete":
    sys.stdout.write("RESET_WIPE_SENTINEL\n")
    sys.stderr.write("RESET_WIPE_ERR_SENTINEL\n")
    sys.stdout.flush()
    sys.stderr.flush()
    save_state({{"vms": {{}}}})
    sys.exit(0)

if cmd == "launch":
    vm = args[args.index("--name") + 1]
    st = load_state()
    st["vms"][vm] = "Running"
    save_state(st)
    # Emit raw AnimatedSpinner sequence + distinct stdout/stderr markers, flush, and block on LATCH1.
    sys.stdout.write("\x1b[2K\x1b[0A\x1b[0ESTDOUT_MARKER_1 \x08|\x08/\x08 \n")
    sys.stderr.write("STDERR_MARKER_1\n")
    sys.stdout.flush()
    sys.stderr.flush()
    while not os.path.exists(LATCH1):
        time.sleep(0.01)
    sys.exit(0)

if cmd == "stop":
    vm = args[-1]
    st = load_state()
    if vm in st["vms"]:
        st["vms"][vm] = "Stopped"
    save_state(st)
    # Block BEFORE printing anything so test can assert step #2 starts with empty preview tails.
    while not os.path.exists(LATCH2):
        time.sleep(0.01)
    sys.stdout.write("STOP_DONE\n")
    sys.stdout.flush()
    sys.exit(0)

if cmd == "list":
    st = load_state()
    lst = [{{"name": name, "state": state, "ipv4": ["10.0.0.2"] if state == "Running" else [], "release": "OBS_JSON_SENTINEL"}} for name, state in st["vms"].items()]
    print(json.dumps({{"list": lst}}))
    sys.exit(0)

if cmd == "info":
    st = load_state()
    if "--snapshots" in args:
        print(json.dumps({{"errors": [], "info": {{}}}}))
        sys.exit(0)
    info = {{}}
    for name, state in st["vms"].items():
        entry = {{
            "state": state,
            "snapshot_count": "0",
            "ipv4": ["10.0.0.2"] if state == "Running" else [],
            "release": "OBS_JSON_SENTINEL",
            "cpu_count": "1" if state == "Running" else "",
        }}
        if state == "Running":
            entry["memory"] = {{"total": 805306368, "used": 1000}}
            entry["disks"] = {{"sda1": {{"total": "5368709120", "used": "1000"}}}}
        info[name] = entry
    print(json.dumps({{"errors": [], "info": info}}))
    sys.exit(0)

if cmd == "snapshots":
    print(json.dumps({{"errors": [], "info": {{}}}}))
    sys.exit(0)

if cmd == "exec":
    print("11111111-2222-3333-4444-555555555555")
    sys.exit(0)

sys.exit(0)
"#,
        state = state_file.display().to_string(),
        latch1 = latch1.display().to_string(),
        latch2 = latch2.display().to_string(),
    );
    write_executable(&fake_bin, &script);

    let session = StudioSession::new();
    session
        .append_configured_action(0, launch_action("vm1"))
        .expect("append launch");
    session
        .append_configured_action(0, stop_action("vm1"))
        .expect("append stop");

    let confirm = session
        .prepare_live_execute(
            fake_bin.display().to_string(),
            "run_once".to_string(),
            1,
            "stop_session".to_string(),
            "always".to_string(),
        )
        .expect("prepare live");
    assert_eq!(
        confirm.warning,
        "This operation deletes all Multipass instances."
    );

    let job_id = session
        .confirm_live_execute(confirm.confirmation_id)
        .expect("confirm live");

    // 1. Wait deterministically until mutation #1's stdout & stderr markers are visible while blocked on LATCH1.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_step0_markers = false;
    while Instant::now() < deadline {
        if let Some(prog) = session.get_live_progress().expect("get_live_progress") {
            assert!(
                !prog.live_stdout_tail.contains("RESET_WIPE_SENTINEL"),
                "reset output leaked into stdout preview"
            );
            assert!(
                !prog.live_stderr_tail.contains("RESET_WIPE_ERR_SENTINEL"),
                "reset output leaked into stderr preview"
            );
            if prog.preview_step_index == Some(0)
                && prog.live_stdout_tail.contains("STDOUT_MARKER_1")
                && prog.live_stderr_tail.contains("STDERR_MARKER_1")
            {
                // Normalized display tail must have zero ANSI/backspace debris.
                assert!(!prog.live_stdout_tail.contains('\x1B'));
                assert!(!prog.live_stdout_tail.contains('\x08'));
                saw_step0_markers = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(15));
    }
    assert!(
        saw_step0_markers,
        "did not observe both stdout and stderr markers while mutation #1 was blocked on LATCH1"
    );

    // 2. Release LATCH1 so mutation #1 finishes, observation runs (emitting OBS_JSON_SENTINEL),
    //    and mutation #2 starts and blocks on LATCH2 BEFORE printing anything.
    fs::write(&latch1, "go").expect("release latch1");

    let deadline2 = Instant::now() + Duration::from_secs(10);
    let mut saw_step1_empty = false;
    while Instant::now() < deadline2 {
        if let Some(prog) = session.get_live_progress().expect("get_live_progress") {
            assert!(
                !prog.live_stdout_tail.contains("OBS_JSON_SENTINEL"),
                "observation JSON leaked into stdout preview"
            );
            assert!(
                !prog.live_stderr_tail.contains("OBS_JSON_SENTINEL"),
                "observation JSON leaked into stderr preview"
            );
            if prog.preview_step_index == Some(1) {
                assert!(
                    prog.live_stdout_tail.is_empty() && prog.live_stderr_tail.is_empty(),
                    "mutation #2 must start with empty preview tails, got stdout={:?} stderr={:?}",
                    prog.live_stdout_tail,
                    prog.live_stderr_tail
                );
                saw_step1_empty = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(15));
    }
    if !saw_step1_empty {
        let term = session.get_job_result(job_id).ok().flatten();
        let detail = term
            .as_ref()
            .and_then(|t| t.artifact_id.clone())
            .and_then(|id| session.get_step_detail(id, 0).ok());
        panic!(
            "did not observe mutation #2 starting with empty preview tails; term={term:?}; step0={detail:?}"
        );
    }

    // 3. Release LATCH2 and wait for completion.
    fs::write(&latch2, "go").expect("release latch2");
    let term = wait_for_job(&session, job_id);
    if term.status != "Passed" {
        let s1 = term
            .artifact_id
            .clone()
            .and_then(|id| session.get_step_detail(id, 1).ok());
        panic!("expected Passed, got term={term:?}; step1={s1:?}");
    }
    let art_id = term.artifact_id.expect("artifact_id");

    // 4. Verify mutation #1's saved CommandReceipt retains the EXACT raw unnormalized bytes.
    let step0 = session.get_step_detail(art_id, 0).expect("step0 detail");
    let receipt = step0.receipt.expect("step0 receipt");
    assert_eq!(
        receipt.stdout,
        "\x1b[2K\x1b[0A\x1b[0ESTDOUT_MARKER_1 \x08|\x08/\x08 \n"
    );
    assert_eq!(receipt.stderr, "STDERR_MARKER_1\n");

    // 5. Verify bounded history recorded the run.
    let hist = session.get_history().expect("get_history");
    assert_eq!(hist.total_runs, 1);
    assert_eq!(hist.passed_runs, 1);

    session.shutdown().expect("shutdown");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn frozen_live_confirmation_rejects_cancel_stale_plan_and_reuse_with_zero_cli_invocations() {
    let dir = temp_dir("confirm_safety");
    let log_file = dir.join("invocations.log");
    let fake_bin = dir.join("logging_cli.sh");
    let script = format!(
        "#!/usr/bin/env bash\necho \"$@\" >> {:?}\nexit 0\n",
        log_file.display().to_string()
    );
    write_executable(&fake_bin, &script);

    let session = StudioSession::new();
    session
        .append_configured_action(0, launch_action("vm1"))
        .expect("append launch");

    // 1. Prepare then cancel -> confirm must fail with 0 CLI invocations.
    let c1 = session
        .prepare_live_execute(
            fake_bin.display().to_string(),
            "run_once".to_string(),
            1,
            "stop_session".to_string(),
            "always".to_string(),
        )
        .expect("prepare c1");
    assert!(
        session
            .cancel_live_execute(c1.confirmation_id.clone())
            .expect("cancel c1")
    );
    assert!(session.confirm_live_execute(c1.confirmation_id).is_err());
    assert!(!log_file.exists(), "cancelled confirmation invoked CLI");

    // 2. Prepare then edit plan -> confirm must fail (stale plan_revision) with 0 CLI invocations.
    let c2 = session
        .prepare_live_execute(
            fake_bin.display().to_string(),
            "run_once".to_string(),
            1,
            "stop_session".to_string(),
            "always".to_string(),
        )
        .expect("prepare c2");
    session.add_manual_test(None).expect("edit plan");
    assert!(
        session
            .confirm_live_execute(c2.confirmation_id.clone())
            .is_err()
    );
    // 3. Duplicate confirmation attempt with already-consumed ID -> still fails with 0 CLI invocations.
    assert!(session.confirm_live_execute(c2.confirmation_id).is_err());
    assert!(
        !log_file.exists(),
        "stale or reused confirmation invoked CLI"
    );

    session.shutdown().expect("shutdown");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn simulator_execute_repeat_n_times_records_bounded_history() {
    let session = StudioSession::new();
    session
        .append_configured_action(0, launch_action("vm1"))
        .expect("append launch");

    let job_id = session
        .start_simulator_execute(
            "repeat_n".to_string(),
            2,
            "stop_session".to_string(),
            FaultSelectionDto::no_fault(),
            0,
        )
        .expect("start simulator execute");
    let term = wait_for_job(&session, job_id);
    if term.status != "Passed" {
        let s1 = term
            .artifact_id
            .clone()
            .and_then(|id| session.get_step_detail(id, 1).ok());
        panic!("expected Passed, got term={term:?}; step1={s1:?}");
    }
    assert!(term.artifact_id.is_some());

    let hist = session.get_history().expect("get_history");
    assert_eq!(hist.total_runs, 2);
    assert_eq!(hist.passed_runs, 2);
    assert_eq!(hist.recent_runs.len(), 2);

    session.shutdown().expect("shutdown");
}
