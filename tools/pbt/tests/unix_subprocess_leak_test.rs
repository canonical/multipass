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

#![cfg(target_os = "linux")]

use multipass_pbt::adapter::AdapterError;
use multipass_pbt::adapter::cli::{CliConfig, MultipassCliAdapter};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn count_dir_entries(dir: &str) -> usize {
    let entries = fs::read_dir(dir).expect("read /proc/self dir");
    entries.count()
}

/// Returns `true` iff `<pid>` is either gone from `/proc` (`ENOENT`) or in `'Z'`/`'X'` state.
fn helper_pid_is_terminated(pid: u32) -> bool {
    let stat_path = format!("/proc/{pid}/stat");
    let Ok(stat_raw) = fs::read_to_string(&stat_path) else {
        return true;
    };
    let Some(close_paren) = stat_raw.rfind(')') else {
        return false;
    };
    let rest = stat_raw[close_paren + 1..].trim_start();
    matches!(rest.chars().next(), Some('Z' | 'X'))
}

#[test]
fn repeated_timeouts_kill_process_group_and_leak_zero_threads_or_fds() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("mp-pbt-leak-test-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");

    let helpers_file = dir.join("helpers.pids");
    let ready_dir = dir.join("ready");
    fs::create_dir_all(&ready_dir).expect("create ready dir");
    let script_path = dir.join("fake-multipass-leak");

    let script = format!(
        r#"#!/usr/bin/env bash
ITER="$1"
MODE="$2"
(
  echo "$BASHPID" >> '{}'
  touch '{}/ready_'"$ITER"
  exec sleep 60
) &
while [ ! -f '{}/ready_'"$ITER" ]; do
  sleep 0.005
done
if [ "$MODE" = "exit-immediately" ]; then
  exit 0
else
  exec sleep 60
fi
"#,
        helpers_file.display(),
        ready_dir.display(),
        ready_dir.display(),
    );
    fs::write(&script_path, script).expect("write script");
    let mut perms = fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script_path, perms).unwrap();

    let adapter = MultipassCliAdapter::new(CliConfig {
        multipass_bin: script_path.to_string_lossy().into_owned(),
        command_timeout: Duration::from_millis(120),
        ..CliConfig::default()
    });

    // Snapshot process-wide thread and open-FD counts in this dedicated single-test process.
    let threads_before = count_dir_entries("/proc/self/task");
    let fds_before = count_dir_entries("/proc/self/fd");

    let start = Instant::now();
    for iter in 0..10 {
        let mode = if iter % 2 == 0 {
            "exit-immediately"
        } else {
            "hang-parent"
        };
        let res = adapter.run_once(&[iter.to_string(), mode.to_string()]);
        assert!(
            matches!(res, Err(AdapterError::TimedOut { .. })),
            "iteration {iter} ({mode}) expected TimedOut, got {res:?}"
        );
    }
    let elapsed = start.elapsed();

    let raw_pids = fs::read_to_string(&helpers_file).unwrap_or_default();
    let helper_pids: Vec<u32> = raw_pids
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim().parse::<u32>().expect("valid helper pid"))
        .collect();

    // Clean up temp files before asserting so temp cleanup runs even if an assertion panics,
    // after capturing all recorded PIDs.
    let cleanup_dir = |p: &Path| {
        let _ = fs::remove_dir_all(p);
    };

    if helper_pids.len() != 10 {
        cleanup_dir(&dir);
        panic!(
            "expected all 10 helper processes to start before timeout, recorded {}: {:?}",
            helper_pids.len(),
            helper_pids
        );
    }

    if elapsed >= Duration::from_secs(5) {
        cleanup_dir(&dir);
        panic!("10 bounded 120ms timeouts took too long: {elapsed:?}");
    }

    // Allow up to 500ms (10ms interval) for asynchronous kernel SIGKILL delivery to group helpers.
    let wait_deadline = Instant::now() + Duration::from_millis(500);
    loop {
        if helper_pids.iter().copied().all(helper_pid_is_terminated) {
            break;
        }
        if Instant::now() >= wait_deadline {
            let states: Vec<(u32, String)> = helper_pids
                .iter()
                .map(|&pid| {
                    let st = fs::read_to_string(format!("/proc/{pid}/stat"))
                        .unwrap_or_else(|_| "<ENOENT>".to_string());
                    (pid, st)
                })
                .collect();
            cleanup_dir(&dir);
            panic!("helper process(es) survived killpg after 500ms: {states:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }

    let threads_after = count_dir_entries("/proc/self/task");
    let fds_after = count_dir_entries("/proc/self/fd");
    cleanup_dir(&dir);

    assert_eq!(
        threads_after, threads_before,
        "thread count leaked across 10 timeouts"
    );
    assert_eq!(
        fds_after, fds_before,
        "open FD count leaked across 10 timeouts"
    );
}
