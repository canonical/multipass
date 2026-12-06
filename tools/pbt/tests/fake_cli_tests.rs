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

#![cfg(unix)]

use multipass_pbt::adapter::AdapterErrorKind;
use multipass_pbt::model::{
    BootIdentityReason, CommandFamily, ExpectedOutcome, MismatchKind, MultipassAction, ResourceSpec,
};
use multipass_pbt::trace::{
    ActualOutcomeSignature, ExecutionPhase, FailureKind, FailureSignature, TraceArtifact,
    TraceStatus,
};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("mp-pbt-{prefix}-{pid}-{nanos}-{seq}"));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn pbt_bin() -> &'static str {
    env!("CARGO_BIN_EXE_multipass-pbt")
}

fn write_executable_script(path: &Path, body: &str) {
    fs::write(path, body).expect("write fake script");
    let mut perms = fs::metadata(path).expect("stat script").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod +x");
}

fn run_pbt(args: &[&str]) -> Output {
    Command::new(pbt_bin())
        .args(args)
        .output()
        .expect("spawn multipass-pbt")
}

fn spec() -> ResourceSpec {
    ResourceSpec {
        cpus: 2,
        memory_mib: 1024,
        disk_mib: 5120,
    }
}

fn write_actions_only_plan(path: &Path, cmds: &[&str]) {
    let default_spec = spec();
    let actions: Vec<MultipassAction> = cmds
        .iter()
        .map(|s| MultipassAction::parse_flexible(s, &default_spec).unwrap())
        .collect();
    let val = serde_json::json!({ "actions": actions });
    fs::write(path, serde_json::to_string_pretty(&val).unwrap()).unwrap();
}

#[test]
fn destructive_gate_and_preflight_validation_make_zero_cli_calls() {
    let dir = TempDirGuard::new("preflight-gates");
    let log_file = dir.path().join("invocations.log");
    let fake_bin = dir.path().join("fake-multipass");
    write_executable_script(
        &fake_bin,
        &format!(
            "#!/usr/bin/env bash\necho \"$*\" >> '{}'\nexit 0\n",
            log_file.display()
        ),
    );

    let valid_plan = dir.path().join("valid.json");
    write_actions_only_plan(
        &valid_plan,
        &["launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M"],
    );

    // 1. Missing `--remove-all-instances` on `--adapter cli`
    let out = run_pbt(&[
        "replay",
        valid_plan.to_str().unwrap(),
        "--adapter",
        "cli",
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!log_file.exists(), "fake CLI must receive 0 calls");

    // 2. Unsupported schema_version
    let bad_schema = dir.path().join("bad_schema.json");
    fs::write(&bad_schema, r#"{"schema_version": 99, "actions": []}"#).unwrap();
    let out = run_pbt(&[
        "replay",
        bad_schema.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!log_file.exists(), "fake CLI must receive 0 calls");

    // 3. Invalid ModelConfig (`max_running_instances > max_instances`)
    let bad_cfg = dir.path().join("bad_cfg.json");
    fs::write(
        &bad_cfg,
        r#"{"config": {"max_instances": 2, "max_running_instances": 5, "pinned_image": "noble", "min_cpus": 1, "max_cpus": 4, "min_memory_mib": 768, "max_memory_mib": 2048, "min_disk_mib": 5120, "max_disk_mib": 10240, "resource_step_mib": 128, "max_snapshots_per_vm": 3, "enable_multi_target": true, "supports_suspend": true, "supports_snapshots": true, "include_idempotent": true, "include_negative": true}, "actions": []}"#,
    )
    .unwrap();
    let out = run_pbt(&[
        "replay",
        bad_cfg.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!log_file.exists(), "fake CLI must receive 0 calls");

    // 4. `--expect-same-failure` on trace with `failure_signature: null`
    let out = run_pbt(&[
        "replay",
        valid_plan.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
        "--expect-same-failure",
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!log_file.exists(), "fake CLI must receive 0 calls");
}

#[test]
fn standalone_actions_only_trace_and_simulator_fault_override_semantics() {
    let dir = TempDirGuard::new("sim-replay");
    let plan = dir.path().join("plan5.json");
    // 5-step sequence where step 2 exercises suspend->start AND step 4 exercises stop->start!
    write_actions_only_plan(
        &plan,
        &[
            "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
            "suspend pbt-vm1",
            "start pbt-vm1",
            "stop pbt-vm1",
            "start pbt-vm1",
        ],
    );

    // 0. Standalone actions-only clean replay (`exit 0`)
    let clean_out = dir.path().join("clean_initial.json");
    let out = run_pbt(&[
        "replay",
        plan.to_str().unwrap(),
        "--output",
        clean_out.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0));
    let clean_trace = TraceArtifact::load_validated(&clean_out).unwrap();
    assert_eq!(clean_trace.status, TraceStatus::Passed);
    assert_eq!(clean_trace.steps.len(), 5);

    // 1. Run with `resume-rotates-boot-id` -> fails at step 2 with `ChangedWithinSameEra` (`exit 1`)
    let faulted_path = dir.path().join("faulted.json");
    let out = run_pbt(&[
        "replay",
        plan.to_str().unwrap(),
        "--adapter",
        "sim",
        "--fault",
        "resume-rotates-boot-id",
        "--output",
        faulted_path.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let faulted_trace = TraceArtifact::load_validated(&faulted_path).unwrap();
    assert_eq!(faulted_trace.failing_step, Some(2));
    let orig_sig = faulted_trace.failure_signature.clone().unwrap();
    assert_eq!(
        orig_sig,
        FailureSignature {
            kind: FailureKind::ModelDivergence {
                command_family: CommandFamily::Start,
                expected_outcome: ExpectedOutcome::Success,
                actual_outcome: ActualOutcomeSignature::Success,
                mismatch_kinds: BTreeSet::from([MismatchKind::BootIdentity(
                    BootIdentityReason::ChangedWithinSameEra
                )]),
            }
        }
    );

    // 2. Replay `faulted.json --expect-same-failure` (no `--fault` flag -> restores recorded fault, `exit 0`)
    let out = run_pbt(&[
        "replay",
        faulted_path.to_str().unwrap(),
        "--expect-same-failure",
    ]);
    assert_eq!(out.status.code(), Some(0));

    // 3. Replay `faulted.json --fault none --expect-same-failure` -> passes (`None` signature), so exits `1`!
    let pass_override = dir.path().join("pass_override.json");
    let out = run_pbt(&[
        "replay",
        faulted_path.to_str().unwrap(),
        "--fault",
        "none",
        "--expect-same-failure",
        "--output",
        pass_override.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let pass_trace = TraceArtifact::load_validated(&pass_override).unwrap();
    assert_eq!(pass_trace.status, TraceStatus::Passed);
    assert!(pass_trace.failure_signature.is_none());

    // 4. Replay `faulted.json --fault cold-start-reuses-boot-id --expect-same-failure` -> fails at step 4
    //    with a SECOND, distinct non-empty signature (`ReusedAcrossEras`), exiting `1`!
    let other_fail = dir.path().join("other_fail.json");
    let out = run_pbt(&[
        "replay",
        faulted_path.to_str().unwrap(),
        "--fault",
        "cold-start-reuses-boot-id",
        "--expect-same-failure",
        "--output",
        other_fail.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let other_trace = TraceArtifact::load_validated(&other_fail).unwrap();
    assert_eq!(other_trace.status, TraceStatus::Failed);
    assert_eq!(other_trace.failing_step, Some(4));
    let second_sig = other_trace.failure_signature.expect("second run must fail");
    assert_ne!(orig_sig, second_sig);
    assert_eq!(
        second_sig,
        FailureSignature {
            kind: FailureKind::ModelDivergence {
                command_family: CommandFamily::Start,
                expected_outcome: ExpectedOutcome::Success,
                actual_outcome: ActualOutcomeSignature::Success,
                mismatch_kinds: BTreeSet::from([MismatchKind::BootIdentity(
                    BootIdentityReason::ReusedAcrossEras
                )]),
            }
        }
    );

    // 5. Replay `faulted.json --fault none` (without `--expect-same-failure`) -> `exit 0`
    let out = run_pbt(&["replay", faulted_path.to_str().unwrap(), "--fault", "none"]);
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn preflight_daemon_unreachable_stops_before_delete_all_wipe() {
    let dir = TempDirGuard::new("preflight-down");
    let log_file = dir.path().join("invocations.log");
    let fake_bin = dir.path().join("fake-multipass");
    // `version --format=json` exits 0 while omitting `"multipassd"` (matching `version.cpp:41-46`).
    write_executable_script(
        &fake_bin,
        &format!(
            r#"#!/usr/bin/env bash
echo "$*" >> '{}'
if [ "$1" = "version" ]; then
  echo '{{"multipass": "1.17.0-dev"}}'
  exit 0
fi
exit 0
"#,
            log_file.display()
        ),
    );

    let plan = dir.path().join("plan.json");
    write_actions_only_plan(
        &plan,
        &["launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M"],
    );
    let out_trace = dir.path().join("out.json");

    let out = run_pbt(&[
        "replay",
        plan.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
        "--output",
        out_trace.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(2));

    let calls = fs::read_to_string(&log_file).unwrap();
    assert!(
        !calls.contains("delete"),
        "delete --all --force must NOT run when preflight fails: {calls}"
    );

    let saved = TraceArtifact::load_validated(&out_trace).unwrap();
    assert_eq!(saved.status, TraceStatus::InfrastructureError);
    assert!(saved.steps.is_empty());
    assert_eq!(
        saved.failure_signature,
        Some(FailureSignature {
            kind: FailureKind::AdapterInfrastructure {
                phase: ExecutionPhase::Preflight,
                error_kind: AdapterErrorKind::DaemonUnreachable,
            }
        })
    );
}

#[test]
fn dirty_reset_preserves_step_init_exit_1_while_replay_reports_initial_reset_exit_2() {
    let dir = TempDirGuard::new("dirty-reset");
    let fake_bin = dir.path().join("fake-multipass");
    write_executable_script(
        &fake_bin,
        r#"#!/usr/bin/env bash
case "$1" in
  version)
    echo '{"multipass":"1.17.0-dev","multipassd":"1.17.0-dev"}'
    ;;
  get)
    case "$2" in
      local.driver) echo "qemu" ;;
      local.ghost.cpus) echo "1" ;;
      local.ghost.memory) echo "1.0GiB" ;;
      local.ghost.disk) echo "5.0GiB" ;;
    esac
    ;;
  delete)
    exit 0
    ;;
  list)
    echo '{"list":[{"name":"ghost","state":"Stopped","ipv4":[]}]}'
    ;;
  snapshots)
    echo '{"errors":[],"info":{}}'
    ;;
  info)
    if [ "$2" = "--snapshots" ]; then
      echo '{"errors":[],"info":{}}'
    else
      echo '{"errors":[],"info":{"ghost":{"state":"Stopped","snapshot_count":"0","cpu_count":"","ipv4":[]}}}'
    fi
    ;;
esac
exit 0
"#,
    );

    // 1. `step init --remove-all-instances` prints mismatch and exits `1`
    let session_file = dir.path().join("session.json");
    let step_out = run_pbt(&[
        "step",
        "init",
        "--session",
        session_file.to_str().unwrap(),
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
        "--remove-all-instances",
    ]);
    assert_eq!(step_out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&step_out.stderr);
    assert!(stderr.contains("[UnexpectedInstance] list[ghost]"));

    // 2. `replay` exits `2` with `InitialReset` + `DirtyAfterReset` and 0 executed steps
    let plan = dir.path().join("plan.json");
    write_actions_only_plan(
        &plan,
        &["launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M"],
    );
    let replay_trace = dir.path().join("replay_dirty.json");
    let rep_out = run_pbt(&[
        "replay",
        plan.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
        "--output",
        replay_trace.to_str().unwrap(),
    ]);
    assert_eq!(rep_out.status.code(), Some(2));
    let saved = TraceArtifact::load_validated(&replay_trace).unwrap();
    assert!(saved.steps.is_empty());
    assert_eq!(
        saved.failure_signature,
        Some(FailureSignature {
            kind: FailureKind::AdapterInfrastructure {
                phase: ExecutionPhase::InitialReset,
                error_kind: AdapterErrorKind::DirtyAfterReset,
            }
        })
    );
}

#[test]
fn missing_vm_during_observation_produces_domain_mismatch_not_infra_error() {
    let dir = TempDirGuard::new("missing-vm-obs");
    let fake_bin = dir.path().join("fake-multipass");
    // `launch` exits 0, `list` remains empty, and per-VM `info pbt-vm1` / `get local.pbt-vm1.*`
    // would fail with exit 2 if called!
    write_executable_script(
        &fake_bin,
        r#"#!/usr/bin/env bash
case "$1" in
  version) echo '{"multipass":"1.17.0-dev","multipassd":"1.17.0-dev"}' ;;
  get)
    if [ "$2" = "local.driver" ]; then
      echo "qemu"
    else
      echo "Invalid setting '$2'" >&2
      exit 2
    fi
    ;;
  delete|launch) exit 0 ;;
  list) echo '{"list":[]}' ;;
  snapshots) echo '{"errors":[],"info":{}}' ;;
  info)
    if [ "$2" = "--snapshots" ]; then
      echo '{"errors":[],"info":{}}'
    else
      echo "info failed: instance does not exist" >&2
      exit 2
    fi
    ;;
esac
exit 0
"#,
    );

    let plan = dir.path().join("plan.json");
    write_actions_only_plan(
        &plan,
        &["launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M"],
    );
    let out_trace = dir.path().join("out.json");
    let out = run_pbt(&[
        "replay",
        plan.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
        "--output",
        out_trace.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let saved = TraceArtifact::load_validated(&out_trace).unwrap();
    assert_eq!(saved.status, TraceStatus::Failed);
    assert!(
        saved.steps[0]
            .mismatches
            .iter()
            .any(|m| m.kind == MismatchKind::MissingInstance)
    );
}

#[test]
fn large_256k_json_bounded_burst_timeout_and_post_launch_output_limit() {
    let dir = TempDirGuard::new("pipes-and-limits");

    // --- Sub-case A: >256 KiB valid JSON on `info --snapshots --format=json` completes cleanly ---
    let big_padding = "A".repeat(280 * 1024);
    let big_json_file = dir.path().join("big_snaps.json");
    let big_snaps_payload = serde_json::json!({
        "errors": [],
        "info": {
            "pbt-vm1": {
                "snapshots": {
                    "s1": {
                        "parent": "",
                        "comment": "ckpt",
                        "children": [],
                        "cpu_count": "2",
                        "memory_size": "1.0GiB",
                        "disk_space": "5.0GiB",
                        "extra_padding": big_padding
                    }
                }
            }
        }
    });
    fs::write(
        &big_json_file,
        serde_json::to_string(&big_snaps_payload).unwrap(),
    )
    .unwrap();

    let short_json_file = dir.path().join("short_snaps.json");
    let short_snaps_payload = serde_json::json!({
        "errors": [],
        "info": {
            "pbt-vm1": {
                "s1": { "comment": "ckpt", "parent": "" }
            }
        }
    });
    fs::write(
        &short_json_file,
        serde_json::to_string(&short_snaps_payload).unwrap(),
    )
    .unwrap();

    let state_dir_a = dir.path().join("state_a");
    fs::create_dir_all(&state_dir_a).unwrap();
    let fake_a = dir.path().join("fake-big-json");
    write_executable_script(
        &fake_a,
        &format!(
            r#"#!/usr/bin/env bash
STATE="{state}"
case "$1" in
  version) echo '{{"multipass":"1.17.0-dev","multipassd":"1.17.0-dev"}}' ;;
  get)
    case "$2" in
      local.driver) echo "qemu" ;;
      local.pbt-vm1.cpus) echo "2" ;;
      local.pbt-vm1.memory) echo "1.0GiB" ;;
      local.pbt-vm1.disk) echo "5.0GiB" ;;
    esac
    ;;
  delete)
    rm -f "$STATE"/*
    ;;
  launch)
    touch "$STATE/running"
    ;;
  stop)
    rm -f "$STATE/running"
    touch "$STATE/stopped"
    ;;
  snapshot)
    touch "$STATE/snapped"
    ;;
  exec)
    echo "11111111-2222-4333-8444-555555555555"
    ;;
  list)
    if [ -f "$STATE/running" ]; then
      echo '{{"list":[{{"name":"pbt-vm1","state":"Running","ipv4":["10.0.0.2"]}}]}}'
    elif [ -f "$STATE/stopped" ]; then
      echo '{{"list":[{{"name":"pbt-vm1","state":"Stopped","ipv4":[]}}]}}'
    else
      echo '{{"list":[]}}'
    fi
    ;;
  snapshots)
    if [ -f "$STATE/snapped" ]; then
      cat '{short_json}'
    else
      echo '{{"errors":[],"info":{{}}}}'
    fi
    ;;
  info)
    if [ "$2" = "--snapshots" ]; then
      if [ -f "$STATE/snapped" ]; then
        cat '{big_json}'
      else
        echo '{{"errors":[],"info":{{}}}}'
      fi
    else
      SNAP_CNT="0"
      [ -f "$STATE/snapped" ] && SNAP_CNT="1"
      if [ -f "$STATE/running" ]; then
        echo "{{\"errors\":[],\"info\":{{\"pbt-vm1\":{{\"state\":\"Running\",\"snapshot_count\":\"$SNAP_CNT\",\"cpu_count\":\"2\",\"ipv4\":[\"10.0.0.2\"],\"memory\":{{\"total\":1073741824}}}}}}}}"
      else
        echo "{{\"errors\":[],\"info\":{{\"pbt-vm1\":{{\"state\":\"Stopped\",\"snapshot_count\":\"$SNAP_CNT\",\"cpu_count\":\"\",\"ipv4\":[]}}}}}}"
      fi
    fi
    ;;
esac
exit 0
"#,
            state = state_dir_a.display(),
            short_json = short_json_file.display(),
            big_json = big_json_file.display(),
        ),
    );

    let plan_a = dir.path().join("plan_a.json");
    let actions_a = vec![
        MultipassAction::Launch {
            vm: "pbt-vm1".into(),
            spec: spec(),
        },
        MultipassAction::Stop {
            targets: multipass_pbt::model::TargetSelector::Names(vec!["pbt-vm1".into()]),
            force: false,
        },
        MultipassAction::Snapshot {
            vm: "pbt-vm1".into(),
            name: Some("s1".into()),
            comment: Some("ckpt".into()),
            restart: false,
        },
    ];
    fs::write(
        &plan_a,
        serde_json::to_string_pretty(&serde_json::json!({ "actions": actions_a })).unwrap(),
    )
    .unwrap();

    let out_a = run_pbt(&[
        "replay",
        plan_a.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_a.to_str().unwrap(),
    ]);
    assert_eq!(
        out_a.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );

    // --- Sub-case B: Bounded 512 KiB burst (< 16 MiB cap) + 30s hang hits TimedOut promptly ---
    let burst_512k = dir.path().join("burst_512k.txt");
    fs::write(&burst_512k, vec![b'B'; 512 * 1024]).unwrap();
    let fake_b = dir.path().join("fake-burst-hang");
    write_executable_script(
        &fake_b,
        &format!(
            r#"#!/usr/bin/env bash
case "$1" in
  version) echo '{{"multipass":"1.17.0-dev","multipassd":"1.17.0-dev"}}' ;;
  get) echo "qemu" ;;
  delete) exit 0 ;;
  list) echo '{{"list":[]}}' ;;
  snapshots|info) echo '{{"errors":[],"info":{{}}}}' ;;
  launch)
    cat '{burst}'
    exec sleep 30
    ;;
esac
exit 0
"#,
            burst = burst_512k.display()
        ),
    );
    let plan_b = dir.path().join("plan_b.json");
    write_actions_only_plan(
        &plan_b,
        &["launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M"],
    );
    let out_b_file = dir.path().join("out_b.json");
    let t0 = Instant::now();
    let out_b = run_pbt(&[
        "replay",
        plan_b.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_b.to_str().unwrap(),
        "--command-timeout-ms",
        "150",
        "--output",
        out_b_file.to_str().unwrap(),
    ]);
    assert!(t0.elapsed() < Duration::from_secs(3));
    assert_eq!(out_b.status.code(), Some(2));
    let trace_b = TraceArtifact::load_validated(&out_b_file).unwrap();
    assert_eq!(
        trace_b.failure_signature,
        Some(FailureSignature {
            kind: FailureKind::AdapterInfrastructure {
                phase: ExecutionPhase::StepMutation,
                error_kind: AdapterErrorKind::TimedOut,
            }
        })
    );

    // --- Sub-case C: Post-launch oversized snapshot JSON triggers StepObservation OutputLimitExceeded ---
    let oversize_16k = dir.path().join("oversize_16k.json");
    fs::write(&oversize_16k, vec![b'X'; 16 * 1024]).unwrap();
    let state_dir_c = dir.path().join("state_c");
    fs::create_dir_all(&state_dir_c).unwrap();
    let fake_c = dir.path().join("fake-oversize-obs");
    write_executable_script(
        &fake_c,
        &format!(
            r#"#!/usr/bin/env bash
STATE="{state}"
case "$1" in
  version) echo '{{"multipass":"1.17.0-dev","multipassd":"1.17.0-dev"}}' ;;
  get)
    case "$2" in
      local.driver) echo "qemu" ;;
      local.pbt-vm1.cpus) echo "2" ;;
      local.pbt-vm1.memory) echo "1.0GiB" ;;
      local.pbt-vm1.disk) echo "5.0GiB" ;;
    esac
    ;;
  delete) rm -f "$STATE/launched" ;;
  launch) touch "$STATE/launched" ;;
  list)
    if [ -f "$STATE/launched" ]; then
      echo '{{"list":[{{"name":"pbt-vm1","state":"Running","ipv4":["10.0.0.2"]}}]}}'
    else
      echo '{{"list":[]}}'
    fi
    ;;
  snapshots) echo '{{"errors":[],"info":{{}}}}' ;;
  info)
    if [ "$2" = "--snapshots" ]; then
      if [ -f "$STATE/launched" ]; then
        cat '{oversize}'
      else
        echo '{{"errors":[],"info":{{}}}}'
      fi
    else
      echo '{{"errors":[],"info":{{"pbt-vm1":{{"state":"Running","snapshot_count":"0","cpu_count":"2","ipv4":["10.0.0.2"],"memory":{{"total":1073741824}}}}}}}}'
    fi
    ;;
esac
exit 0
"#,
            state = state_dir_c.display(),
            oversize = oversize_16k.display(),
        ),
    );
    let over_cap_file = dir.path().join("over_cap.json");
    let t_cap = Instant::now();
    let out_c = run_pbt(&[
        "replay",
        plan_b.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_c.to_str().unwrap(),
        "--max-output-bytes",
        "4096",
        "--output",
        over_cap_file.to_str().unwrap(),
    ]);
    assert!(t_cap.elapsed() < Duration::from_secs(3));
    assert_eq!(out_c.status.code(), Some(2));
    let trace_c = TraceArtifact::load_validated(&over_cap_file).unwrap();
    assert_eq!(
        trace_c.failure_signature,
        Some(FailureSignature {
            kind: FailureKind::AdapterInfrastructure {
                phase: ExecutionPhase::StepObservation,
                error_kind: AdapterErrorKind::OutputLimitExceeded,
            }
        })
    );

    // Replaying `over_cap.json` without `--max-output-bytes` restores `4096` and reproduces it!
    let out_c_replay = run_pbt(&[
        "replay",
        over_cap_file.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_c.to_str().unwrap(),
        "--expect-same-failure",
    ]);
    assert_eq!(out_c_replay.status.code(), Some(0));
}

#[test]
fn cli_timeout_persistence_and_override_precedence_all_on_cli_adapter() {
    let dir = TempDirGuard::new("cli-timeout-precedence");
    let state_dir = dir.path().join("state");
    fs::create_dir_all(&state_dir).unwrap();
    let fake_bin = dir.path().join("fake-slow-exec");
    // `exec` sleeps 0.6s (600 ms): strictly between 200 ms and the 5000 ms default!
    write_executable_script(
        &fake_bin,
        &format!(
            r#"#!/usr/bin/env bash
STATE="{state}"
case "$1" in
  version) echo '{{"multipass":"1.17.0-dev","multipassd":"1.17.0-dev"}}' ;;
  get)
    case "$2" in
      local.driver) echo "qemu" ;;
      local.pbt-vm1.cpus) echo "2" ;;
      local.pbt-vm1.memory) echo "1.0GiB" ;;
      local.pbt-vm1.disk) echo "5.0GiB" ;;
    esac
    ;;
  delete) rm -f "$STATE/launched" ;;
  launch) touch "$STATE/launched" ;;
  list)
    if [ -f "$STATE/launched" ]; then
      echo '{{"list":[{{"name":"pbt-vm1","state":"Running","ipv4":["10.0.0.2"]}}]}}'
    else
      echo '{{"list":[]}}'
    fi
    ;;
  snapshots) echo '{{"errors":[],"info":{{}}}}' ;;
  info)
    if [ "$2" = "--snapshots" ]; then
      echo '{{"errors":[],"info":{{}}}}'
    else
      echo '{{"errors":[],"info":{{"pbt-vm1":{{"state":"Running","snapshot_count":"0","cpu_count":"2","ipv4":["10.0.0.2"],"memory":{{"total":1073741824}}}}}}}}'
    fi
    ;;
  exec)
    sleep 0.6
    echo "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"
    ;;
esac
exit 0
"#,
            state = state_dir.display()
        ),
    );

    let plan = dir.path().join("plan.json");
    write_actions_only_plan(
        &plan,
        &["launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M"],
    );
    let timed_out_json = dir.path().join("timed_out.json");

    // Run 1: `--ssh-stabilization-ms 200` -> fails (`exit 2`, `StepObservation` `TimedOut`)
    let run1 = run_pbt(&[
        "replay",
        plan.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
        "--ssh-stabilization-ms",
        "200",
        "--output",
        timed_out_json.to_str().unwrap(),
    ]);
    assert_eq!(run1.status.code(), Some(2));
    let saved = TraceArtifact::load_validated(&timed_out_json).unwrap();
    assert_eq!(
        saved
            .environment
            .as_ref()
            .and_then(|e| e.ssh_stabilization_ms),
        Some(200)
    );
    assert_eq!(
        saved.failure_signature,
        Some(FailureSignature {
            kind: FailureKind::AdapterInfrastructure {
                phase: ExecutionPhase::StepObservation,
                error_kind: AdapterErrorKind::TimedOut,
            }
        })
    );

    // Run 2: Omitting `--ssh-stabilization-ms` on `--adapter cli` restores `200 ms` and reproduces failure (`exit 0`)
    let run2 = run_pbt(&[
        "replay",
        timed_out_json.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
        "--expect-same-failure",
    ]);
    assert_eq!(run2.status.code(), Some(0));

    // Run 3: Explicit `--ssh-stabilization-ms 2000` overrides `200 ms` and passes (`exit 0`)
    let run3 = run_pbt(&[
        "replay",
        timed_out_json.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
        "--ssh-stabilization-ms",
        "2000",
    ]);
    assert_eq!(run3.status.code(), Some(0));
}

#[test]
fn generate_and_run_cli_equivalence_non_empty_coverage_and_legacy_v1_replay() {
    let dir = TempDirGuard::new("gen-and-run");

    // 1. `generate` with `u64::MAX` weight + `--coverage-output`
    let gen_out = dir.path().join("gen.json");
    let cov_out = dir.path().join("cov.json");
    let out1 = run_pbt(&[
        "generate",
        "--seed",
        "123",
        "--steps",
        "20",
        "--weights",
        "18446744073709551615,1,1",
        "--output",
        gen_out.to_str().unwrap(),
        "--coverage-output",
        cov_out.to_str().unwrap(),
    ]);
    assert_eq!(
        out1.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    let gen_trace = TraceArtifact::load_validated(&gen_out).unwrap();
    let cov_report: multipass_pbt::generation::CoverageReport =
        serde_json::from_str(&fs::read_to_string(&cov_out).unwrap()).unwrap();
    assert_eq!(cov_report.steps_planned, 20);
    assert!(!cov_report.planned_atoms.is_empty());

    // 2. `run --cases 1` with same seed & weights produces identical `actions` and non-empty `verified_atoms`
    let run_out = dir.path().join("run1.json");
    let camp_out = dir.path().join("camp.json");
    let out2 = run_pbt(&[
        "run",
        "--seed",
        "123",
        "--cases",
        "1",
        "--steps",
        "20",
        "--weights",
        "18446744073709551615,1,1",
        "--output",
        run_out.to_str().unwrap(),
        "--campaign-output",
        camp_out.to_str().unwrap(),
    ]);
    assert_eq!(out2.status.code(), Some(0));
    let run_trace = TraceArtifact::load_validated(&run_out).unwrap();
    assert_eq!(gen_trace.actions, run_trace.actions);
    let camp_summary: multipass_pbt::generation::CampaignSummary =
        serde_json::from_str(&fs::read_to_string(&camp_out).unwrap()).unwrap();
    assert_eq!(camp_summary.coverage.steps_verified, 20);
    assert!(!camp_summary.coverage.verified_atoms.is_empty());

    // 3. Legacy 3-field `GenerationMetadata` CLI replay (`exit 0`)
    let legacy_file = dir.path().join("legacy.json");
    fs::write(
        &legacy_file,
        r#"{
            "schema_version": 1,
            "generation": { "seed": 1, "generator_version": "0.1.0", "strategy": "handcrafted" },
            "actions": [
                { "Launch": { "vm": "pbt-leg1", "spec": { "cpus": 1, "memory_mib": 1024, "disk_mib": 5120 } } }
            ]
        }"#,
    )
    .unwrap();
    let leg_out = run_pbt(&["replay", legacy_file.to_str().unwrap()]);
    assert_eq!(leg_out.status.code(), Some(0));

    // 4. End-to-end CLI bug hunt (`run --fault broken-snapshot-reparent`) -> `replay --expect-same-failure`
    let bug_trace = dir.path().join("bug.json");
    let bug_run = run_pbt(&[
        "run",
        "--adapter",
        "sim",
        "--fault",
        "broken-snapshot-reparent",
        "--seed",
        "2026",
        "--cases",
        "30",
        "--steps",
        "45",
        "--output",
        bug_trace.to_str().unwrap(),
    ]);
    assert_eq!(bug_run.status.code(), Some(1));
    let bug_replay = run_pbt(&[
        "replay",
        bug_trace.to_str().unwrap(),
        "--expect-same-failure",
    ]);
    assert_eq!(bug_replay.status.code(), Some(0));
}

#[test]
fn run_cli_preflight_and_safety_gates_make_zero_cli_calls() {
    let dir = TempDirGuard::new("run-cli-gates");
    let log_file = dir.path().join("invocations.log");
    let fake_bin = dir.path().join("fake-multipass");
    write_executable_script(
        &fake_bin,
        &format!(
            "#!/usr/bin/env bash\necho \"$*\" >> '{}'\nexit 0\n",
            log_file.display()
        ),
    );

    let bin = fake_bin.to_str().unwrap();
    let bad_invocations: &[&[&str]] = &[
        // Missing `--remove-all-instances`
        &["run", "--adapter", "cli", "--multipass-bin", bin],
        // Zero steps
        &[
            "run",
            "--adapter",
            "cli",
            "--remove-all-instances",
            "--multipass-bin",
            bin,
            "--steps",
            "0",
        ],
        // Zero cases
        &[
            "run",
            "--adapter",
            "cli",
            "--remove-all-instances",
            "--multipass-bin",
            bin,
            "--cases",
            "0",
        ],
        // Zero total weights
        &[
            "run",
            "--adapter",
            "cli",
            "--remove-all-instances",
            "--multipass-bin",
            bin,
            "--weights",
            "0,0,0",
        ],
        // Positive weight only on disabled Negative class
        &[
            "run",
            "--adapter",
            "cli",
            "--remove-all-instances",
            "--multipass-bin",
            bin,
            "--weights",
            "0,0,100",
            "--no-negative",
        ],
        // `--fault` passed with `--adapter cli`
        &[
            "run",
            "--adapter",
            "cli",
            "--remove-all-instances",
            "--multipass-bin",
            bin,
            "--fault",
            "force-stop-hang",
        ],
    ];

    for args in bad_invocations {
        let out = run_pbt(args);
        assert_eq!(out.status.code(), Some(2), "expected exit 2 for {args:?}");
        assert!(
            !log_file.exists(),
            "fake CLI must receive 0 calls for {args:?}"
        );
    }
}

#[test]
fn cli_shrink_end_to_end_workflow_and_baseline_error_distinctions() {
    let dir = TempDirGuard::new("cli-shrink-e2e");
    let raw_fail = dir.path().join("raw_fail.json");
    let min_fail = dir.path().join("min_fail.json");
    let shrink_sum = dir.path().join("shrink_summary.json");

    // 1. `run` discovers `ghost-deleted-vm` (`exit 1`)
    let run_out = run_pbt(&[
        "run",
        "--adapter",
        "sim",
        "--fault",
        "ghost-deleted-vm",
        "--seed",
        "2026",
        "--cases",
        "30",
        "--steps",
        "45",
        "--output",
        raw_fail.to_str().unwrap(),
    ]);
    assert_eq!(run_out.status.code(), Some(1));
    let raw_trace = TraceArtifact::load_validated(&raw_fail).unwrap();

    // 2. `shrink` restores `ghost-deleted-vm` from `raw_fail.json`, minimizes it (`exit 0`)
    let shrink_out = run_pbt(&[
        "shrink",
        raw_fail.to_str().unwrap(),
        "--output",
        min_fail.to_str().unwrap(),
        "--summary-output",
        shrink_sum.to_str().unwrap(),
    ]);
    assert_eq!(
        shrink_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&shrink_out.stderr)
    );
    let min_trace = TraceArtifact::load_validated(&min_fail).unwrap();
    let sum_json: multipass_pbt::shrink::ShrinkSummary =
        serde_json::from_str(&fs::read_to_string(&shrink_sum).unwrap()).unwrap();
    assert_eq!(min_trace.failure_signature, raw_trace.failure_signature);
    assert!(sum_json.baseline_reproduced);
    assert!(sum_json.final_action_count <= sum_json.baseline_action_count);
    assert!(min_trace.shrunk_from.is_some());

    // 3. `replay --expect-same-failure` on `min_fail.json` reproduces exact signature (`exit 0`)
    let replay_out = run_pbt(&[
        "replay",
        min_fail.to_str().unwrap(),
        "--expect-same-failure",
    ]);
    assert_eq!(replay_out.status.code(), Some(0));

    // 4. Baseline non-reproduction (`--fault none`) -> `exit 1` and NO `--output` written!
    let should_not_exist_1 = dir.path().join("no_out_nonrepro.json");
    let nonrepro_sum = dir.path().join("nonrepro_sum.json");
    let nonrepro_out = run_pbt(&[
        "shrink",
        raw_fail.to_str().unwrap(),
        "--fault",
        "none",
        "--output",
        should_not_exist_1.to_str().unwrap(),
        "--summary-output",
        nonrepro_sum.to_str().unwrap(),
    ]);
    assert_eq!(nonrepro_out.status.code(), Some(1));
    assert!(!should_not_exist_1.exists());
    let nonrepro_parsed: multipass_pbt::shrink::ShrinkSummary =
        serde_json::from_str(&fs::read_to_string(&nonrepro_sum).unwrap()).unwrap();
    assert!(!nonrepro_parsed.baseline_reproduced);
    assert!(nonrepro_parsed.aborted_by_infrastructure_error.is_none());

    // 5. Baseline infrastructure failure (`Preflight` `DaemonUnreachable`) -> `exit 2` and NO `--output` written!
    let fake_down = dir.path().join("fake-daemon-down");
    write_executable_script(
        &fake_down,
        "#!/usr/bin/env bash\nif [ \"$1\" = \"version\" ]; then\n  echo '{\"multipass\":\"1.17.0-dev\"}'\n  exit 0\nfi\nexit 1\n",
    );
    let should_not_exist_2 = dir.path().join("no_out_infra.json");
    let infra_sum = dir.path().join("infra_sum.json");
    let infra_out = run_pbt(&[
        "shrink",
        raw_fail.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_down.to_str().unwrap(),
        "--output",
        should_not_exist_2.to_str().unwrap(),
        "--summary-output",
        infra_sum.to_str().unwrap(),
    ]);
    assert_eq!(infra_out.status.code(), Some(2));
    assert!(!should_not_exist_2.exists());
    let infra_parsed: multipass_pbt::shrink::ShrinkSummary =
        serde_json::from_str(&fs::read_to_string(&infra_sum).unwrap()).unwrap();
    let phase_err = infra_parsed
        .aborted_by_infrastructure_error
        .expect("must retain Preflight DaemonUnreachable in ShrinkSummary");
    assert_eq!(phase_err.phase, ExecutionPhase::Preflight);
    assert_eq!(phase_err.error.kind(), AdapterErrorKind::DaemonUnreachable);
}

#[test]
fn cli_shrink_zero_call_preflight_and_illegal_baseline_gates() {
    let dir = TempDirGuard::new("cli-shrink-gates");
    let log_file = dir.path().join("calls.log");
    let fake_bin = dir.path().join("fake-multipass");
    write_executable_script(
        &fake_bin,
        &format!(
            "#!/usr/bin/env bash\necho \"$*\" >> '{}'\nexit 0\n",
            log_file.display()
        ),
    );
    let out_unused = dir.path().join("unused_out.json");

    // Fixture 1: Passing trace (`failure_signature: null`)
    let passing_trace_path = dir.path().join("passing.json");
    write_actions_only_plan(
        &passing_trace_path,
        &["launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M"],
    );

    // Fixture 2: Illegal baseline prefix (launches 2 running VMs under `max_running_instances: 1`)
    let illegal_prefix_path = dir.path().join("illegal_prefix.json");
    let illegal_cfg = multipass_pbt::model::ModelConfig {
        max_running_instances: 1,
        ..Default::default()
    };
    let mut illegal_trace = TraceArtifact::new_planned(
        illegal_cfg,
        vec![
            MultipassAction::Launch {
                vm: "pbt-vm1".into(),
                spec: spec(),
            },
            MultipassAction::Launch {
                vm: "pbt-vm2".into(),
                spec: spec(),
            },
        ],
        None,
    )
    .unwrap();
    illegal_trace.status = multipass_pbt::trace::TraceStatus::Failed;
    illegal_trace.failing_step = Some(1);
    illegal_trace.failure_signature = Some(FailureSignature {
        kind: FailureKind::ModelDivergence {
            command_family: multipass_pbt::model::CommandFamily::Launch,
            expected_outcome: multipass_pbt::model::ExpectedOutcome::Success,
            actual_outcome: multipass_pbt::trace::ActualOutcomeSignature::UnclassifiedExit {
                exit_code: 1,
            },
            mismatch_kinds: std::iter::once(multipass_pbt::model::MismatchKind::MissingInstance)
                .collect(),
        },
    });
    illegal_trace.save(&illegal_prefix_path).unwrap();

    // Fixture 3: StepObservation `TimedOut` infrastructure trace
    let mut step_infra = illegal_trace.clone();
    step_infra.config = multipass_pbt::model::ModelConfig::default();
    step_infra.status = multipass_pbt::trace::TraceStatus::InfrastructureError;
    step_infra.failure_signature = Some(FailureSignature {
        kind: FailureKind::AdapterInfrastructure {
            phase: ExecutionPhase::StepObservation,
            error_kind: AdapterErrorKind::TimedOut,
        },
    });
    let step_infra_path = dir.path().join("step_infra.json");
    step_infra.save(&step_infra_path).unwrap();

    // Fixture 4: 0-step `Preflight` infrastructure trace
    let mut setup_infra = step_infra.clone();
    setup_infra.failing_step = None;
    setup_infra.failure_signature = Some(FailureSignature {
        kind: FailureKind::AdapterInfrastructure {
            phase: ExecutionPhase::Preflight,
            error_kind: AdapterErrorKind::DaemonUnreachable,
        },
    });
    let setup_infra_path = dir.path().join("setup_infra.json");
    setup_infra.save(&setup_infra_path).unwrap();

    let bin = fake_bin.to_str().unwrap();
    let out = out_unused.to_str().unwrap();
    let bad_cases: &[&[&str]] = &[
        // (a) Illegal baseline prefix
        &[
            "shrink",
            illegal_prefix_path.to_str().unwrap(),
            "--adapter",
            "cli",
            "--remove-all-instances",
            "--multipass-bin",
            bin,
            "--output",
            out,
        ],
        // (b) Passing trace (`failure_signature: null`)
        &[
            "shrink",
            passing_trace_path.to_str().unwrap(),
            "--adapter",
            "cli",
            "--remove-all-instances",
            "--multipass-bin",
            bin,
            "--output",
            out,
        ],
        // (c) StepObservation infra trace without `--allow-infra-shrink`
        &[
            "shrink",
            step_infra_path.to_str().unwrap(),
            "--adapter",
            "cli",
            "--remove-all-instances",
            "--multipass-bin",
            bin,
            "--output",
            out,
        ],
        // (d) 0-step Preflight failure even WITH `--allow-infra-shrink`
        &[
            "shrink",
            setup_infra_path.to_str().unwrap(),
            "--adapter",
            "cli",
            "--remove-all-instances",
            "--allow-infra-shrink",
            "--multipass-bin",
            bin,
            "--output",
            out,
        ],
        // (e) `--max-replays 0`
        &[
            "shrink",
            step_infra_path.to_str().unwrap(),
            "--adapter",
            "cli",
            "--remove-all-instances",
            "--allow-infra-shrink",
            "--max-replays",
            "0",
            "--multipass-bin",
            bin,
            "--output",
            out,
        ],
        // (f) Missing `--remove-all-instances` on `--adapter cli`
        &[
            "shrink",
            step_infra_path.to_str().unwrap(),
            "--adapter",
            "cli",
            "--allow-infra-shrink",
            "--multipass-bin",
            bin,
            "--output",
            out,
        ],
    ];

    for args in bad_cases {
        let res = run_pbt(args);
        assert_eq!(res.status.code(), Some(2), "expected exit 2 for {args:?}");
        assert!(
            !out_unused.exists(),
            "output must not be created for {args:?}"
        );
        assert!(
            !log_file.exists(),
            "fake CLI must receive 0 calls for {args:?}"
        );
    }
}

#[test]
fn fake_cli_restart_and_restore_branching_snapshot_workflow() {
    let dir = TempDirGuard::new("fake-cli-restart-restore");
    let state_dir = dir.path().join("state");
    fs::create_dir_all(&state_dir).unwrap();
    let fake_bin = dir.path().join("fake-multipass-rr");

    // Python-backed stateful fake `multipass` CLI modeling `launch`, `restart`, `stop`,
    // `snapshot`, `restore --destructive`, `start`, `list`, `info`, `snapshots`, `get`, and `exec`!
    write_executable_script(
        &fake_bin,
        &format!(
            r#"#!/usr/bin/env python3
import json, os, pathlib, sys

state_file = pathlib.Path({state_file:?})
if state_file.exists():
    db = json.loads(state_file.read_text())
else:
    db = {{"vms": {{}}, "seq": 1}}

def save():
    state_file.write_text(json.dumps(db))

def next_uuid():
    n = db["seq"]
    db["seq"] = n + 1
    return f"00000000-0000-4000-8000-{{n:012x}}"

args = sys.argv[1:]
cmd = args[0] if args else ""

if cmd == "version":
    print(json.dumps({{"multipass": "1.17.0-dev", "multipassd": "1.17.0-dev"}}))
elif cmd == "get":
    key = args[1]
    if key == "local.driver":
        print("qemu")
    else:
        _, vm, field = key.split(".")
        spec = db["vms"][vm]["spec"]
        print(spec[field])
elif cmd == "delete" and "--all" in args:
    db["vms"] = {{}}
    save()
elif cmd == "launch":
    name = args[args.index("--name") + 1]
    db["vms"][name] = {{
        "state": "Running",
        "boot_id": next_uuid(),
        "spec": {{"cpus": "2", "memory": "1.0GiB", "disk": "5.0GiB"}},
        "snapshots": {{}},
        "head": "",
    }}
    save()
elif cmd == "restart":
    ro = "--running-only" in args
    targets = [a for a in args[1:] if not a.startswith("-")]
    for t in targets:
        if t not in db["vms"]:
            sys.stderr.write(f'instance "{{t}}" does not exist\n')
            sys.exit(2)
    err = None
    for t in targets:
        vm = db["vms"][t]
        if ro and vm["state"] != "Running":
            err = f"restart failed: Instance '{{t}}' is not running\n"
        else:
            vm["state"] = "Running"
            vm["boot_id"] = next_uuid()
    save()
    if err:
        sys.stderr.write(err)
        sys.exit(1)
elif cmd == "stop":
    for t in [a for a in args[1:] if not a.startswith("-")]:
        db["vms"][t]["state"] = "Stopped"
    save()
elif cmd == "start":
    for t in [a for a in args[1:] if not a.startswith("-")]:
        if db["vms"][t]["state"] == "Stopped":
            db["vms"][t]["boot_id"] = next_uuid()
        db["vms"][t]["state"] = "Running"
    save()
elif cmd == "snapshot":
    snap_name = args[args.index("--name") + 1]
    vm_name = args[-1]
    vm = db["vms"][vm_name]
    vm["snapshots"][snap_name] = {{"parent": vm["head"], "comment": ""}}
    vm["head"] = snap_name
    save()
elif cmd == "restore":
    destructive = "--destructive" in args or "-d" in args
    target = [a for a in args[1:] if not a.startswith("-")][0]
    vm_name, snap_name = target.split(".")
    vm = db["vms"][vm_name]
    if snap_name not in vm["snapshots"]:
        sys.stderr.write(f"No such snapshot: {{target}}\n")
        sys.exit(2)
    if vm["state"] != "Stopped":
        sys.stderr.write("Multipass can only restore snapshots of stopped instances.\n")
        sys.exit(1)
    if not destructive:
        sys.stderr.write("Unable to query client for confirmation. Use '--destructive' to automatically discard current machine state.\n")
        sys.exit(1)
    vm["head"] = snap_name
    save()
elif cmd == "list":
    lst = []
    for name, vm in sorted(db["vms"].items()):
        lst.append({{
            "name": name,
            "state": vm["state"],
            "ipv4": ["10.0.0.2"] if vm["state"] == "Running" else [],
        }})
    print(json.dumps({{"list": lst}}))
elif cmd == "snapshots":
    info = {{}}
    for name, vm in sorted(db["vms"].items()):
        if not vm["snapshots"]:
            continue
        info[name] = {{
            sn: {{"parent": sd["parent"], "comment": sd["comment"]}}
            for sn, sd in sorted(vm["snapshots"].items())
        }}
    print(json.dumps({{"errors": [], "info": info}}))
elif cmd == "info":
    if "--snapshots" in args:
        info = {{}}
        for name, vm in sorted(db["vms"].items()):
            snaps = vm["snapshots"]
            if not snaps:
                continue
            det = {{}}
            for sn, sd in sorted(snaps.items()):
                children = sorted([k for k, v in snaps.items() if v["parent"] == sn])
                det[sn] = {{
                    "parent": sd["parent"],
                    "comment": sd["comment"],
                    "children": children,
                    "cpu_count": "2",
                    "memory_size": "1.0GiB",
                    "disk_space": "5.0GiB",
                }}
            info[name] = {{"snapshots": det}}
        print(json.dumps({{"errors": [], "info": info}}))
    else:
        info = {{}}
        for name in args[2:]:
            if name not in db["vms"]:
                sys.stderr.write(f'instance "{{name}}" does not exist\n')
                sys.exit(2)
            vm = db["vms"][name]
            running = vm["state"] == "Running"
            info[name] = {{
                "state": vm["state"],
                "snapshot_count": str(len(vm["snapshots"])),
                "cpu_count": "2" if running else "",
                "ipv4": ["10.0.0.2"] if running else [],
                "memory": {{"total": 1073741824}} if running else {{}},
            }}
        print(json.dumps({{"errors": [], "info": info}}))
elif cmd == "exec":
    vm_name = args[1]
    print(db["vms"][vm_name]["boot_id"])
"#,
            state_file = state_dir.join("db.json").to_string_lossy()
        ),
    );

    let plan_path = dir.path().join("restart_restore_plan.json");
    write_actions_only_plan(
        &plan_path,
        &[
            "launch pbt-vm1 --cpus 2 --memory 1024M --disk 5120M",
            "restart pbt-vm1",
            "stop pbt-vm1",
            "restart --running-only pbt-vm1",
            "snapshot pbt-vm1 --name s1",
            "snapshot pbt-vm1 --name s2",
            "restore pbt-vm1.s1",
            "restore --destructive pbt-vm1.s1",
            "snapshot pbt-vm1 --name s3",
            "start pbt-vm1",
        ],
    );
    let out_trace = dir.path().join("executed_rr.json");
    let res = run_pbt(&[
        "replay",
        plan_path.to_str().unwrap(),
        "--adapter",
        "cli",
        "--remove-all-instances",
        "--multipass-bin",
        fake_bin.to_str().unwrap(),
        "--output",
        out_trace.to_str().unwrap(),
    ]);
    assert_eq!(
        res.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    let executed = TraceArtifact::load_validated(&out_trace).unwrap();
    assert_eq!(executed.steps.len(), 10);
    assert!(executed.steps.iter().all(|s| s.passed));
}
