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

use crate::adapter::{
    ActualOutcome, AdapterError, CommandReceipt, EnvironmentMetadata, LiveCommandOutput,
    MultipassAdapter, ObservationBundle, StabilizationPoll,
};
use crate::model::{
    BootIdentityChecker, DetailedSnapshotObs, InfoEntryObs, LifecycleState, ListEntryObs, Mismatch,
    ModelConfig, MultipassAction, MultipassState, RawObservation, RejectionKind,
    ResourceSettingsObs, SnapshotsDetailedMap, SnapshotsShortMap, compare_observation,
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
#[cfg(unix)]
use std::process::Child;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const DEFAULT_COMMAND_TIMEOUT_MS: u64 = 600_000;
pub const DEFAULT_SSH_STABILIZATION_MS: u64 = 5_000;
pub const DEFAULT_SSH_POLL_INTERVAL_MS: u64 = 250;
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DRAIN_BYTES_PER_PASS: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct CliConfig {
    pub multipass_bin: String,
    pub command_timeout: Duration,
    pub ssh_stabilization_deadline: Duration,
    pub ssh_poll_interval: Duration,
    pub max_output_bytes: usize,
}

impl Default for CliConfig {
    fn default() -> Self {
        Self {
            multipass_bin: "multipass".to_string(),
            command_timeout: Duration::from_millis(DEFAULT_COMMAND_TIMEOUT_MS),
            ssh_stabilization_deadline: Duration::from_millis(DEFAULT_SSH_STABILIZATION_MS),
            ssh_poll_interval: Duration::from_millis(DEFAULT_SSH_POLL_INTERVAL_MS),
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MultipassCliAdapter {
    config: CliConfig,
    live_output: Option<Arc<Mutex<LiveCommandOutput>>>,
}

impl MultipassCliAdapter {
    pub fn new(config: CliConfig) -> Self {
        Self {
            config,
            live_output: None,
        }
    }

    /// Attaches an ephemeral, bounded live-output preview sink used exclusively by
    /// `MultipassAdapter::execute` (never by `environment_info`, `observe`, or `reset`).
    pub fn with_live_output(mut self, sink: Arc<Mutex<LiveCommandOutput>>) -> Self {
        self.live_output = Some(sink);
        self
    }

    pub fn cli_config(&self) -> &CliConfig {
        &self.config
    }

    /// Runs a single command with `self.config.command_timeout` and `self.config.max_output_bytes`.
    pub fn run_once(&self, args: &[String]) -> Result<CommandReceipt, AdapterError> {
        run_multipass_with_timeout(
            &self.config.multipass_bin,
            args,
            self.config.command_timeout,
            self.config.max_output_bytes,
        )
    }

    /// Runs `multipass delete --all --force`, collects observation against `s0`, and returns any
    /// mismatches without converting dirty state into `Err(AdapterError::DirtyAfterReset)`.
    /// Used by `multipass-pbt step init` to preserve mismatch diagnostics and exit code `1`.
    pub fn wipe_and_observe(
        &mut self,
        model_config: &ModelConfig,
    ) -> Result<(ObservationBundle, Vec<Mismatch>), AdapterError> {
        let wipe_args = vec![
            "delete".to_string(),
            "--all".to_string(),
            "--force".to_string(),
        ];
        let receipt = self.run_once(&wipe_args)?;
        if receipt.outcome != ActualOutcome::Success {
            return Err(AdapterError::ObservationCommandFailed {
                command: receipt.argv.join(" "),
                exit_code: receipt.exit_code,
                stderr: receipt.stderr,
            });
        }

        let initial_state = MultipassState::new();
        let mut checker = BootIdentityChecker::new();
        let bundle = self.observe(&initial_state, model_config)?;
        let mismatches =
            compare_observation(&initial_state, model_config, &bundle.raw, &mut checker);
        Ok((bundle, mismatches))
    }

    fn expect_ok_obs(
        &self,
        args: &[String],
        timeout: Duration,
    ) -> Result<CommandReceipt, AdapterError> {
        let receipt = run_multipass_with_timeout(
            &self.config.multipass_bin,
            args,
            timeout,
            self.config.max_output_bytes,
        )?;
        if receipt.outcome != ActualOutcome::Success {
            return Err(AdapterError::ObservationCommandFailed {
                command: receipt.argv.join(" "),
                exit_code: receipt.exit_code,
                stderr: receipt.stderr,
            });
        }
        Ok(receipt)
    }

    fn observe_info_with_ssh_stabilization(
        &self,
        info_args: &[String],
        expected_state: &MultipassState,
        present_vms: &[String],
        list_entries: &mut BTreeMap<String, ListEntryObs>,
        polls: &mut Vec<StabilizationPoll>,
    ) -> Result<BTreeMap<String, InfoEntryObs>, AdapterError> {
        let start = Instant::now();
        let deadline = start + self.config.ssh_stabilization_deadline;
        let deadline_ms = self.config.ssh_stabilization_deadline.as_millis() as u64;
        let present_set: BTreeSet<&str> = present_vms.iter().map(String::as_str).collect();
        let mut attempt = 0;

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() && attempt > 0 {
                return Err(AdapterError::TimedOut {
                    command: format!("{} {}", self.config.multipass_bin, info_args.join(" ")),
                    timeout_ms: deadline_ms,
                });
            }
            let call_timeout = remaining
                .max(Duration::from_millis(1))
                .min(self.config.command_timeout);

            attempt += 1;
            let receipt = match run_multipass_with_timeout(
                &self.config.multipass_bin,
                info_args,
                call_timeout,
                self.config.max_output_bytes,
            ) {
                Ok(r) => r,
                Err(AdapterError::TimedOut { command, .. }) => {
                    return Err(AdapterError::TimedOut {
                        command,
                        timeout_ms: deadline_ms.min(self.config.command_timeout.as_millis() as u64),
                    });
                }
                Err(err) => return Err(err),
            };
            let elapsed_ms = start.elapsed().as_millis() as u64;

            if receipt.outcome == ActualOutcome::Success {
                let parsed = parse_info_json(&receipt.stdout).map_err(|details| {
                    AdapterError::MalformedJson {
                        command: info_args.join(" "),
                        details,
                    }
                })?;

                // Only stabilize for VMs that are both expected Running AND actually present in
                // `"Running"` state on the daemon; never poll past a daemon lifecycle mismatch.
                let expected_and_present_running: Vec<&String> = expected_state
                    .vms
                    .iter()
                    .filter(|(name, vm)| {
                        vm.lifecycle == LifecycleState::Running
                            && present_set.contains(name.as_str())
                    })
                    .map(|(name, _)| name)
                    .collect();

                let states_already_running = expected_and_present_running
                    .iter()
                    .all(|name| parsed.get(*name).is_some_and(|e| e.state == "Running"));

                let runtime_ready = expected_and_present_running.iter().all(|name| {
                    parsed
                        .get(*name)
                        .is_some_and(|e| !e.cpu_count.is_empty() && !e.ipv4.is_empty())
                });

                if attempt > 1 || !runtime_ready {
                    polls.push(StabilizationPoll {
                        target: "info".to_string(),
                        attempt,
                        elapsed_ms,
                        exit_code: Some(receipt.exit_code),
                        output_or_error: format!("runtime_ready={runtime_ready}"),
                    });
                }

                if !states_already_running || runtime_ready || Instant::now() >= deadline {
                    if attempt > 1
                        && runtime_ready
                        && let Ok(refreshed_list) = self.expect_ok_obs(
                            &["list".to_string(), "--format=json".to_string()],
                            self.config.command_timeout,
                        )
                        && let Ok(new_list) = parse_list_json(&refreshed_list.stdout)
                    {
                        *list_entries = new_list;
                    }
                    return Ok(parsed);
                }
            } else {
                polls.push(StabilizationPoll {
                    target: "info".to_string(),
                    attempt,
                    elapsed_ms,
                    exit_code: Some(receipt.exit_code),
                    output_or_error: receipt.stderr.trim().to_string(),
                });
                if Instant::now() >= deadline {
                    return Err(AdapterError::ObservationCommandFailed {
                        command: receipt.argv.join(" "),
                        exit_code: receipt.exit_code,
                        stderr: receipt.stderr,
                    });
                }
            }

            let sleep_rem = deadline.saturating_duration_since(Instant::now());
            if sleep_rem.is_zero() {
                return Err(AdapterError::ObservationCommandFailed {
                    command: receipt.argv.join(" "),
                    exit_code: receipt.exit_code,
                    stderr: receipt.stderr,
                });
            }
            thread::sleep(sleep_rem.min(self.config.ssh_poll_interval));
        }
    }

    fn observe_boot_id_stabilized(
        &self,
        vm_name: &str,
        polls: &mut Vec<StabilizationPoll>,
    ) -> Result<Option<String>, AdapterError> {
        let args = vec![
            "exec".to_string(),
            vm_name.to_string(),
            "--".to_string(),
            "cat".to_string(),
            "/proc/sys/kernel/random/boot_id".to_string(),
        ];
        let start = Instant::now();
        let deadline = start + self.config.ssh_stabilization_deadline;
        let deadline_ms = self.config.ssh_stabilization_deadline.as_millis() as u64;
        let mut attempt = 0;
        let mut first_seen: Option<String> = None;

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() && attempt > 0 {
                return Ok(first_seen);
            }
            let call_timeout = remaining
                .max(Duration::from_millis(1))
                .min(self.config.command_timeout);

            attempt += 1;
            let receipt = match run_multipass_with_timeout(
                &self.config.multipass_bin,
                &args,
                call_timeout,
                self.config.max_output_bytes,
            ) {
                Ok(r) => r,
                Err(AdapterError::TimedOut { command, .. }) => {
                    return Err(AdapterError::TimedOut {
                        command,
                        timeout_ms: deadline_ms.min(self.config.command_timeout.as_millis() as u64),
                    });
                }
                Err(err) => return Err(err),
            };
            let elapsed_ms = start.elapsed().as_millis() as u64;

            if receipt.outcome == ActualOutcome::Success {
                let uuid = receipt.stdout.trim().to_string();
                if attempt == 1 {
                    return Ok(Some(uuid));
                }
                polls.push(StabilizationPoll {
                    target: format!("{vm_name}.boot_id"),
                    attempt,
                    elapsed_ms,
                    exit_code: Some(receipt.exit_code),
                    output_or_error: uuid.clone(),
                });
                match &first_seen {
                    None => {
                        first_seen = Some(uuid);
                    }
                    Some(prev) if prev == &uuid => {
                        return Ok(Some(uuid));
                    }
                    Some(prev) => {
                        return Err(AdapterError::UnstableBootIdDuringStabilization {
                            vm: vm_name.to_string(),
                            first: prev.clone(),
                            second: uuid,
                        });
                    }
                }
            } else {
                polls.push(StabilizationPoll {
                    target: format!("{vm_name}.boot_id"),
                    attempt,
                    elapsed_ms,
                    exit_code: Some(receipt.exit_code),
                    output_or_error: receipt.stderr.trim().to_string(),
                });
                if Instant::now() >= deadline {
                    return Ok(None);
                }
            }

            let sleep_rem = deadline.saturating_duration_since(Instant::now());
            if sleep_rem.is_zero() {
                return Ok(first_seen);
            }
            thread::sleep(sleep_rem.min(self.config.ssh_poll_interval));
        }
    }
}

impl MultipassAdapter for MultipassCliAdapter {
    fn configured_environment(&self, config: &ModelConfig) -> EnvironmentMetadata {
        EnvironmentMetadata {
            adapter_kind: "multipass-cli".to_string(),
            multipass_client_version: None,
            multipassd_version: None,
            backend_driver: None,
            pinned_image: config.pinned_image.clone(),
            simulator_fault: None,
            command_timeout_ms: Some(self.config.command_timeout.as_millis() as u64),
            ssh_stabilization_ms: Some(self.config.ssh_stabilization_deadline.as_millis() as u64),
            max_output_bytes: Some(self.config.max_output_bytes),
        }
    }

    fn environment_info(
        &mut self,
        config: &ModelConfig,
    ) -> Result<EnvironmentMetadata, AdapterError> {
        let mut env = self.configured_environment(config);

        let ver_receipt = self.expect_ok_obs(
            &["version".to_string(), "--format=json".to_string()],
            self.config.command_timeout,
        )?;
        let (client_ver, daemon_ver) =
            parse_version_json(&ver_receipt.stdout).map_err(|details| {
                AdapterError::MalformedJson {
                    command: "multipass version --format=json".to_string(),
                    details,
                }
            })?;

        let Some(multipassd_version) = daemon_ver.filter(|s| !s.trim().is_empty()) else {
            return Err(AdapterError::DaemonUnreachable {
                command: "multipass version --format=json".to_string(),
                stderr: "version JSON omitted `multipassd` (daemon is not reachable)".to_string(),
            });
        };

        let driver_receipt = self.expect_ok_obs(
            &["get".to_string(), "local.driver".to_string()],
            self.config.command_timeout,
        )?;
        let driver = driver_receipt.stdout.trim().to_string();

        env.multipass_client_version = Some(client_ver);
        env.multipassd_version = Some(multipassd_version);
        if !driver.is_empty() {
            env.backend_driver = Some(driver);
        }
        Ok(env)
    }

    fn reset(&mut self, config: &ModelConfig) -> Result<ObservationBundle, AdapterError> {
        let (bundle, mismatches) = self.wipe_and_observe(config)?;
        if !mismatches.is_empty() {
            return Err(AdapterError::DirtyAfterReset {
                observation: Box::new(bundle.raw),
                mismatches,
            });
        }
        Ok(bundle)
    }

    fn execute(
        &mut self,
        action: &MultipassAction,
        config: &ModelConfig,
    ) -> Result<CommandReceipt, AdapterError> {
        let args = action.to_cli_args(&config.pinned_image);
        #[cfg(unix)]
        {
            run_multipass_with_timeout_unix(
                &self.config.multipass_bin,
                &args,
                self.config.command_timeout,
                self.config.max_output_bytes,
                self.live_output.as_ref(),
            )
        }
        #[cfg(not(unix))]
        {
            self.run_once(&args)
        }
    }

    fn observe(
        &mut self,
        expected_state: &MultipassState,
        config: &ModelConfig,
    ) -> Result<ObservationBundle, AdapterError> {
        let start = Instant::now();
        let mut polls = Vec::new();
        let timeout = self.config.command_timeout;

        // 1. Global `multipass list --format=json` (zero polling)
        let list_receipt =
            self.expect_ok_obs(&["list".to_string(), "--format=json".to_string()], timeout)?;
        let mut list_entries = parse_list_json(&list_receipt.stdout).map_err(|details| {
            AdapterError::MalformedJson {
                command: "multipass list --format=json".to_string(),
                details,
            }
        })?;

        // 2. `multipass info <deleted_vm>` checks (zero polling)
        let mut deleted_info_missing = BTreeMap::new();
        for deleted_vm in &expected_state.deleted_vms {
            let info_del = self.run_once(&[
                "info".to_string(),
                "--format=json".to_string(),
                deleted_vm.clone(),
            ])?;
            let is_missing =
                info_del.outcome == ActualOutcome::Rejected(RejectionKind::MissingInstance);
            deleted_info_missing.insert(deleted_vm.clone(), is_missing);
        }

        // 3. Per-VM `info` & `get` ONLY for VMs actually present in `list_entries` so missing
        //    expected VMs produce clean `MismatchKind::MissingInstance` rather than `ObservationCommandFailed`.
        let present_vms: Vec<String> = list_entries.keys().cloned().collect();
        let any_expected_and_present_running = present_vms.iter().any(|vm_name| {
            expected_state
                .vms
                .get(vm_name)
                .is_some_and(|vm| vm.lifecycle == LifecycleState::Running)
        });

        let mut info_entries = BTreeMap::new();
        if !present_vms.is_empty() {
            let mut info_args = vec!["info".to_string(), "--format=json".to_string()];
            info_args.extend(present_vms.iter().cloned());

            if any_expected_and_present_running {
                info_entries = self.observe_info_with_ssh_stabilization(
                    &info_args,
                    expected_state,
                    &present_vms,
                    &mut list_entries,
                    &mut polls,
                )?;
            } else {
                let receipt = self.expect_ok_obs(&info_args, timeout)?;
                info_entries = parse_info_json(&receipt.stdout).map_err(|details| {
                    AdapterError::MalformedJson {
                        command: info_args.join(" "),
                        details,
                    }
                })?;
            }
        }

        // 4. `multipass get local.<vm>.{cpus,memory,disk}` for present VMs (zero polling)
        let mut resource_settings = BTreeMap::new();
        for vm_name in &present_vms {
            let cpus = self
                .expect_ok_obs(
                    &["get".to_string(), format!("local.{vm_name}.cpus")],
                    timeout,
                )?
                .stdout
                .trim()
                .to_string();
            let memory = self
                .expect_ok_obs(
                    &["get".to_string(), format!("local.{vm_name}.memory")],
                    timeout,
                )?
                .stdout
                .trim()
                .to_string();
            let disk = self
                .expect_ok_obs(
                    &["get".to_string(), format!("local.{vm_name}.disk")],
                    timeout,
                )?
                .stdout
                .trim()
                .to_string();
            resource_settings.insert(vm_name.clone(), ResourceSettingsObs { cpus, memory, disk });
        }

        // 5. `multipass snapshots --format=json` & `multipass info --snapshots --format=json`
        let mut snapshots_short = BTreeMap::new();
        let mut snapshots_detailed = BTreeMap::new();
        if config.supports_snapshots {
            let snap_receipt = self.expect_ok_obs(
                &["snapshots".to_string(), "--format=json".to_string()],
                timeout,
            )?;
            snapshots_short = parse_snapshots_json(&snap_receipt.stdout).map_err(|details| {
                AdapterError::MalformedJson {
                    command: "multipass snapshots --format=json".to_string(),
                    details,
                }
            })?;

            let det_receipt = self.expect_ok_obs(
                &[
                    "info".to_string(),
                    "--snapshots".to_string(),
                    "--format=json".to_string(),
                ],
                timeout,
            )?;
            snapshots_detailed =
                parse_detailed_snapshots_json(&det_receipt.stdout).map_err(|details| {
                    AdapterError::MalformedJson {
                        command: "multipass info --snapshots --format=json".to_string(),
                        details,
                    }
                })?;
        }

        // 6. Guest `/proc/sys/kernel/random/boot_id` ONLY for VMs both expected Running AND
        //    observed `"Running"` in `list`/`info`.
        let mut raw_boot_ids = BTreeMap::new();
        for (vm_name, vm_state) in &expected_state.vms {
            let observed_running = list_entries
                .get(vm_name)
                .is_some_and(|e| e.state == "Running")
                || info_entries
                    .get(vm_name)
                    .is_some_and(|e| e.state == "Running");
            if vm_state.lifecycle == LifecycleState::Running
                && observed_running
                && let Some(uuid) = self.observe_boot_id_stabilized(vm_name, &mut polls)?
            {
                raw_boot_ids.insert(vm_name.clone(), uuid);
            }
        }

        Ok(ObservationBundle {
            raw: RawObservation {
                list_entries,
                info_entries,
                deleted_info_missing,
                resource_settings,
                snapshots_short,
                snapshots_detailed,
                raw_boot_ids,
            },
            stabilization_polls: polls,
            duration_ms: start.elapsed().as_millis() as u64,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrainOutcome {
    WouldBlock,
    BudgetReached,
    LimitExceeded,
    Eof,
}

/// Reads up to `max_bytes_per_pass` from `reader` into `buf` while enforcing a per-stream
/// captured payload limit `buf.len() <= max_total_bytes`.
pub fn drain_nonblocking_stream<R: Read>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes_per_pass: usize,
    max_total_bytes: usize,
) -> io::Result<DrainOutcome> {
    let mut scratch = [0_u8; 4096];
    let mut read_this_pass = 0_usize;

    loop {
        if read_this_pass >= max_bytes_per_pass {
            return Ok(DrainOutcome::BudgetReached);
        }
        let pass_remaining = max_bytes_per_pass - read_this_pass;
        let chunk_cap = scratch.len().min(pass_remaining).max(1);
        match reader.read(&mut scratch[..chunk_cap]) {
            Ok(0) => return Ok(DrainOutcome::Eof),
            Ok(n) => {
                if buf.len().saturating_add(n) > max_total_bytes {
                    let keep = max_total_bytes.saturating_sub(buf.len());
                    if keep > 0 {
                        buf.extend_from_slice(&scratch[..keep]);
                    }
                    return Ok(DrainOutcome::LimitExceeded);
                }
                buf.extend_from_slice(&scratch[..n]);
                read_this_pass += n;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                return Ok(DrainOutcome::WouldBlock);
            }
            Err(err) => return Err(err),
        }
    }
}

/// Helper used by unit tests and non-blocking collectors to drain a finite stream to EOF,
/// mapping `LimitExceeded` and `io::Error` into `AdapterError`.
pub fn collect_stream_bounded<R: Read>(
    command: &str,
    stream: &str,
    reader: &mut R,
    max_bytes_per_pass: usize,
    max_total_bytes: usize,
) -> Result<Vec<u8>, AdapterError> {
    let mut buf = Vec::new();
    loop {
        match drain_nonblocking_stream(reader, &mut buf, max_bytes_per_pass, max_total_bytes) {
            Ok(DrainOutcome::Eof) => return Ok(buf),
            Ok(DrainOutcome::BudgetReached | DrainOutcome::WouldBlock) => continue,
            Ok(DrainOutcome::LimitExceeded) => {
                return Err(AdapterError::OutputLimitExceeded {
                    command: command.to_string(),
                    stream: stream.to_string(),
                    limit_bytes: max_total_bytes,
                });
            }
            Err(err) => {
                return Err(AdapterError::PipeIo {
                    command: command.to_string(),
                    stream: stream.to_string(),
                    message: err.to_string(),
                });
            }
        }
    }
}

#[cfg(unix)]
pub fn run_multipass_with_timeout(
    multipass_bin: &str,
    args: &[String],
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<CommandReceipt, AdapterError> {
    run_multipass_with_timeout_unix(multipass_bin, args, timeout, max_output_bytes, None)
}

#[cfg(unix)]
fn run_multipass_with_timeout_unix(
    multipass_bin: &str,
    args: &[String],
    timeout: Duration,
    max_output_bytes: usize,
    live_output: Option<&Arc<Mutex<LiveCommandOutput>>>,
) -> Result<CommandReceipt, AdapterError> {
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::process::CommandExt;

    fn set_nonblocking(fd: RawFd) -> io::Result<()> {
        // SAFETY: `fd` is a valid open pipe file descriptor owned by `ChildStdout`/`ChildStderr`.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Setting `O_NONBLOCK` on an owned pipe descriptor is async-safe and valid.
        let rc = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn terminate_process_group(pgid: libc::pid_t, child: &mut Child) {
        if pgid > 0 {
            // SAFETY: `pgid` is the dedicated process group created via `process_group(0)` for `child`.
            unsafe {
                let _ = libc::killpg(pgid, libc::SIGKILL);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    fn poll_open_pipes(stdout_fd: Option<RawFd>, stderr_fd: Option<RawFd>, wait_slice: Duration) {
        let mut fds = Vec::with_capacity(2);
        let events = libc::POLLIN | libc::POLLHUP | libc::POLLERR;
        if let Some(fd) = stdout_fd {
            fds.push(libc::pollfd {
                fd,
                events,
                revents: 0,
            });
        }
        if let Some(fd) = stderr_fd {
            fds.push(libc::pollfd {
                fd,
                events,
                revents: 0,
            });
        }
        if fds.is_empty() {
            thread::sleep(wait_slice.min(Duration::from_millis(10)));
            return;
        }
        let timeout_ms = (wait_slice.as_millis() as libc::c_int).max(1);
        // SAFETY: `fds` points to valid `pollfd` entries on stack/heap for the duration of `poll`.
        unsafe {
            let _ = libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms);
        }
    }

    let mut full_argv = Vec::with_capacity(args.len() + 1);
    full_argv.push(multipass_bin.to_string());
    full_argv.extend(args.iter().cloned());
    let command_desc = full_argv.join(" ");

    let start = Instant::now();
    let deadline = start + timeout;
    let timeout_ms = timeout.as_millis() as u64;

    let mut cmd = Command::new(multipass_bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = cmd.spawn().map_err(|err| AdapterError::Spawn {
        bin: multipass_bin.to_string(),
        message: err.to_string(),
    })?;
    let pgid = child.id() as libc::pid_t;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    if let Some(ref out) = stdout_pipe
        && let Err(err) = set_nonblocking(out.as_raw_fd())
    {
        drop(stdout_pipe);
        drop(stderr_pipe);
        terminate_process_group(pgid, &mut child);
        return Err(AdapterError::PipeIo {
            command: command_desc,
            stream: "stdout".to_string(),
            message: err.to_string(),
        });
    }
    if let Some(ref err_pipe) = stderr_pipe
        && let Err(err) = set_nonblocking(err_pipe.as_raw_fd())
    {
        drop(stdout_pipe);
        drop(stderr_pipe);
        terminate_process_group(pgid, &mut child);
        return Err(AdapterError::PipeIo {
            command: command_desc,
            stream: "stderr".to_string(),
            message: err.to_string(),
        });
    }

    let mut stdout_buf = Vec::new();
    let mut stderr_buf = Vec::new();
    let mut exit_status = None;

    loop {
        let mut hit_budget = false;

        if let Some(ref mut out) = stdout_pipe {
            let prev_len = stdout_buf.len();
            match drain_nonblocking_stream(
                out,
                &mut stdout_buf,
                MAX_DRAIN_BYTES_PER_PASS,
                max_output_bytes,
            ) {
                Ok(outcome) => {
                    if stdout_buf.len() > prev_len
                        && let Some(sink) = live_output
                        && let Ok(mut guard) = sink.lock()
                    {
                        guard.push_stdout(&stdout_buf[prev_len..]);
                    }
                    match outcome {
                        DrainOutcome::Eof => stdout_pipe = None,
                        DrainOutcome::BudgetReached => hit_budget = true,
                        DrainOutcome::WouldBlock => {}
                        DrainOutcome::LimitExceeded => {
                            drop(stdout_pipe);
                            drop(stderr_pipe);
                            terminate_process_group(pgid, &mut child);
                            return Err(AdapterError::OutputLimitExceeded {
                                command: command_desc,
                                stream: "stdout".to_string(),
                                limit_bytes: max_output_bytes,
                            });
                        }
                    }
                }
                Err(err) => {
                    drop(stdout_pipe);
                    drop(stderr_pipe);
                    terminate_process_group(pgid, &mut child);
                    return Err(AdapterError::PipeIo {
                        command: command_desc,
                        stream: "stdout".to_string(),
                        message: err.to_string(),
                    });
                }
            }
        }

        if let Some(ref mut err_pipe) = stderr_pipe {
            let prev_len = stderr_buf.len();
            match drain_nonblocking_stream(
                err_pipe,
                &mut stderr_buf,
                MAX_DRAIN_BYTES_PER_PASS,
                max_output_bytes,
            ) {
                Ok(outcome) => {
                    if stderr_buf.len() > prev_len
                        && let Some(sink) = live_output
                        && let Ok(mut guard) = sink.lock()
                    {
                        guard.push_stderr(&stderr_buf[prev_len..]);
                    }
                    match outcome {
                        DrainOutcome::Eof => stderr_pipe = None,
                        DrainOutcome::BudgetReached => hit_budget = true,
                        DrainOutcome::WouldBlock => {}
                        DrainOutcome::LimitExceeded => {
                            drop(stdout_pipe);
                            drop(stderr_pipe);
                            terminate_process_group(pgid, &mut child);
                            return Err(AdapterError::OutputLimitExceeded {
                                command: command_desc,
                                stream: "stderr".to_string(),
                                limit_bytes: max_output_bytes,
                            });
                        }
                    }
                }
                Err(err) => {
                    drop(stdout_pipe);
                    drop(stderr_pipe);
                    terminate_process_group(pgid, &mut child);
                    return Err(AdapterError::PipeIo {
                        command: command_desc,
                        stream: "stderr".to_string(),
                        message: err.to_string(),
                    });
                }
            }
        }

        let mut child_just_exited = false;
        if exit_status.is_none() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_status = Some(status);
                    child_just_exited = true;
                }
                Ok(None) => {}
                Err(err) => {
                    drop(stdout_pipe);
                    drop(stderr_pipe);
                    terminate_process_group(pgid, &mut child);
                    return Err(AdapterError::Spawn {
                        bin: multipass_bin.to_string(),
                        message: err.to_string(),
                    });
                }
            }
        }

        if exit_status.is_some() && stdout_pipe.is_none() && stderr_pipe.is_none() {
            break;
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            drop(stdout_pipe);
            drop(stderr_pipe);
            terminate_process_group(pgid, &mut child);
            return Err(AdapterError::TimedOut {
                command: command_desc,
                timeout_ms,
            });
        }

        if hit_budget || child_just_exited {
            continue;
        }

        let wait_slice = remaining.min(Duration::from_millis(20));
        poll_open_pipes(
            stdout_pipe.as_ref().map(AsRawFd::as_raw_fd),
            stderr_pipe.as_ref().map(AsRawFd::as_raw_fd),
            wait_slice,
        );
    }

    let duration_ms = start.elapsed().as_millis() as u64;
    let status = exit_status.expect("loop exits only when exit_status is Some");
    let stdout = String::from_utf8_lossy(&stdout_buf).into_owned();
    let stderr = String::from_utf8_lossy(&stderr_buf).into_owned();
    let exit_code_opt = status.code();
    let outcome = classify_command_output(&command_desc, exit_code_opt, &stdout, &stderr)?;

    Ok(CommandReceipt {
        argv: full_argv,
        exit_code: exit_code_opt.unwrap_or(-1),
        stdout,
        stderr,
        duration_ms,
        outcome,
    })
}

#[cfg(not(unix))]
pub fn run_multipass_with_timeout(
    multipass_bin: &str,
    args: &[String],
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<CommandReceipt, AdapterError> {
    use std::sync::mpsc;

    fn spawn_reader<R: Read + Send + 'static>(
        command_desc: String,
        stream_name: &'static str,
        mut pipe: R,
        max_output_bytes: usize,
    ) -> mpsc::Receiver<Result<Vec<u8>, AdapterError>> {
        let (tx, rx) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let res = collect_stream_bounded(
                &command_desc,
                stream_name,
                &mut pipe,
                MAX_DRAIN_BYTES_PER_PASS,
                max_output_bytes,
            );
            let _ = tx.send(res);
        });
        rx
    }

    let mut full_argv = Vec::with_capacity(args.len() + 1);
    full_argv.push(multipass_bin.to_string());
    full_argv.extend(args.iter().cloned());
    let command_desc = full_argv.join(" ");

    let start = Instant::now();
    let deadline = start + timeout;
    let timeout_ms = timeout.as_millis() as u64;

    let mut child = Command::new(multipass_bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| AdapterError::Spawn {
            bin: multipass_bin.to_string(),
            message: err.to_string(),
        })?;

    let stdout_rx = spawn_reader(
        command_desc.clone(),
        "stdout",
        child.stdout.take().expect("piped stdout"),
        max_output_bytes,
    );
    let stderr_rx = spawn_reader(
        command_desc.clone(),
        "stderr",
        child.stderr.take().expect("piped stderr"),
        max_output_bytes,
    );

    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(AdapterError::TimedOut {
                        command: command_desc,
                        timeout_ms,
                    });
                }
                thread::sleep(remaining.min(Duration::from_millis(20)));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(AdapterError::Spawn {
                    bin: multipass_bin.to_string(),
                    message: err.to_string(),
                });
            }
        }
    };

    let rem_out = deadline.saturating_duration_since(Instant::now());
    let stdout_bytes = match stdout_rx.recv_timeout(rem_out) {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => return Err(err),
        Err(_) => {
            return Err(AdapterError::TimedOut {
                command: command_desc,
                timeout_ms,
            });
        }
    };

    let rem_err = deadline.saturating_duration_since(Instant::now());
    let stderr_bytes = match stderr_rx.recv_timeout(rem_err) {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => return Err(err),
        Err(_) => {
            return Err(AdapterError::TimedOut {
                command: command_desc,
                timeout_ms,
            });
        }
    };

    let duration_ms = start.elapsed().as_millis() as u64;
    let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
    let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();
    let exit_code_opt = status.code();
    let outcome = classify_command_output(&command_desc, exit_code_opt, &stdout, &stderr)?;

    Ok(CommandReceipt {
        argv: full_argv,
        exit_code: exit_code_opt.unwrap_or(-1),
        stdout,
        stderr,
        duration_ms,
        outcome,
    })
}

/// Classifies raw `(exit_code, stdout, stderr)` into a typed domain outcome or `AdapterError`.
pub fn classify_command_output(
    command_desc: &str,
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Result<ActualOutcome, AdapterError> {
    let Some(code) = exit_code else {
        return Err(AdapterError::TerminatedBySignal {
            command: command_desc.to_string(),
        });
    };

    let combined = format!("{stderr}\n{stdout}");
    let lower = combined.to_ascii_lowercase();

    // Transport / daemon connection failures NEVER satisfy `Rejected(_)`.
    if lower.contains("cannot connect to the multipass socket")
        || lower.contains("socket connection failed")
        || lower.contains("failed to connect to all addresses")
        || lower.contains("transport closed")
    {
        return Err(AdapterError::DaemonUnreachable {
            command: command_desc.to_string(),
            stderr: stderr.trim().to_string(),
        });
    }

    if code == 0 {
        return Ok(ActualOutcome::Success);
    }

    if has_clone_line_prefix(&lower, "invalid destination instance name:") {
        return Ok(ActualOutcome::Rejected(RejectionKind::InvalidResources));
    }
    if has_clone_line_prefix(&lower, "multipass can only clone stopped instances") {
        return Ok(ActualOutcome::Rejected(
            RejectionKind::InvalidLifecycleState,
        ));
    }

    if lower.contains("snapshot already exists") {
        return Ok(ActualOutcome::Rejected(RejectionKind::SnapshotNameTaken));
    }
    if lower.contains("no such snapshot") {
        return Ok(ActualOutcome::Rejected(RejectionKind::MissingSnapshot));
    }
    if lower.contains("does not exist") {
        return Ok(ActualOutcome::Rejected(RejectionKind::MissingInstance));
    }
    if lower.contains("already exists") {
        return Ok(ActualOutcome::Rejected(RejectionKind::NameAlreadyExists));
    }
    if lower.contains("unable to query client for confirmation")
        || lower.contains("cannot get confirmation from client")
        || lower.contains("cannot request confirmation from client")
    {
        return Ok(ActualOutcome::Rejected(
            RejectionKind::ConfirmationUnavailable,
        ));
    }
    if lower.contains("cannot shut down suspended instance")
        || lower.contains("cannot shut down instance")
        || lower.contains("only take snapshots of stopped instances")
        || lower.contains("only restore snapshots of stopped instances")
        || lower.contains("cannot start the instance")
        || has_instance_not_running_diagnostic(&lower)
    {
        return Ok(ActualOutcome::Rejected(
            RejectionKind::InvalidLifecycleState,
        ));
    }
    if lower.contains("invalid cpu count")
        || lower.contains("invalid memory size")
        || lower.contains("invalid disk size")
        || lower.contains("invalid instance name")
        || lower.contains("invalid snapshot name")
        || lower.contains("invalid arguments supplied")
        || lower.contains("below minimum")
    {
        return Ok(ActualOutcome::Rejected(RejectionKind::InvalidResources));
    }

    Ok(ActualOutcome::UnclassifiedFailure {
        exit_code: code,
        stderr: stderr.trim().to_string(),
    })
}

/// Matches clone-specific daemon diagnostics at the start of the error message (after stripping
/// the CLI's `"clone failed:"` prefix) so an arbitrary instance name echoing diagnostic text
/// cannot trigger a false positive.
fn has_clone_line_prefix(lower: &str, prefix: &str) -> bool {
    lower.lines().any(|line| {
        let trimmed = line.trim();
        let body = trimmed
            .strip_prefix("clone failed:")
            .map(str::trim)
            .unwrap_or(trimmed);
        body.starts_with(prefix)
    })
}

/// Matches Multipass's `Instance '<name>' is not running` (`daemon.cpp:3980`) without matching
/// generic service/helper messages like `"multipassd service is not running"`.
fn has_instance_not_running_diagnostic(lower: &str) -> bool {
    lower.lines().any(|line| {
        if let Some((_, rest)) = line.split_once("instance '")
            && let Some((name, _)) = rest.split_once("' is not running")
        {
            !name.is_empty() && !name.contains('\'')
        } else {
            false
        }
    })
}

/// Parses `multipass version --format=json` (`json_formatter.cpp:318-337`).
pub fn parse_version_json(raw_json: &str) -> Result<(String, Option<String>), String> {
    let root: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|e| format!("invalid JSON: {e}"))?;
    let client = root
        .get("multipass")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing `multipass` string in version JSON".to_string())?
        .to_string();
    let daemon = match root.get("multipassd") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| "expected string `multipassd` in version JSON".to_string())?
                .to_string(),
        ),
    };
    Ok((client, daemon))
}

/// Parses `multipass list --format=json` (`json_formatter.cpp:166-187`).
pub fn parse_list_json(raw_json: &str) -> Result<BTreeMap<String, ListEntryObs>, String> {
    let root: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|e| format!("invalid JSON: {e}"))?;
    let list = root
        .get("list")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "missing `list` array".to_string())?;

    let mut out = BTreeMap::new();
    for item in list {
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing `name` string in list entry".to_string())?;
        let state = item
            .get("state")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("missing `state` string for `{name}`"))?;
        let ipv4_arr = item
            .get("ipv4")
            .and_then(|v| v.as_array())
            .ok_or_else(|| format!("missing `ipv4` array for `{name}`"))?;
        let ipv4 = ipv4_arr
            .iter()
            .map(|ip| {
                ip.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("non-string IPv4 entry for `{name}`"))
            })
            .collect::<Result<Vec<_>, _>>()?;

        out.insert(
            name.to_string(),
            ListEntryObs {
                state: state.to_string(),
                ipv4,
            },
        );
    }
    Ok(out)
}

/// Parses `multipass info --format=json <vms...>` (`json_formatter.cpp:84-164`).
pub fn parse_info_json(raw_json: &str) -> Result<BTreeMap<String, InfoEntryObs>, String> {
    let root: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|e| format!("invalid JSON: {e}"))?;
    let info_obj = root
        .get("info")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "missing `info` object".to_string())?;

    let mut out = BTreeMap::new();
    for (vm_name, details) in info_obj {
        let state = details
            .get("state")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("missing `state` in info[{vm_name}]"))?
            .to_string();

        let snapshot_count =
            match details.get("snapshot_count") {
                None => None,
                Some(v) => {
                    let s = v.as_str().ok_or_else(|| {
                        format!("expected string `snapshot_count` in info[{vm_name}]")
                    })?;
                    Some(s.parse::<usize>().map_err(|_| {
                        format!("invalid `snapshot_count` '{s}' in info[{vm_name}]")
                    })?)
                }
            };

        let cpu_count = details
            .get("cpu_count")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("missing string `cpu_count` in info[{vm_name}]"))?
            .to_string();

        let ipv4 = details
            .get("ipv4")
            .and_then(|v| v.as_array())
            .ok_or_else(|| format!("missing `ipv4` array in info[{vm_name}]"))?
            .iter()
            .map(|ip| {
                ip.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("non-string IPv4 in info[{vm_name}]"))
            })
            .collect::<Result<Vec<_>, _>>()?;

        let memory_total_bytes = details
            .get("memory")
            .and_then(|m| m.get("total"))
            .and_then(|t| t.as_u64());

        out.insert(
            vm_name.clone(),
            InfoEntryObs {
                state,
                snapshot_count,
                cpu_count,
                ipv4,
                memory_total_bytes,
            },
        );
    }
    Ok(out)
}

/// Parses `multipass snapshots --format=json` (`json_formatter.cpp:189-210`).
pub fn parse_snapshots_json(raw_json: &str) -> Result<SnapshotsShortMap, String> {
    let root: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|e| format!("invalid JSON: {e}"))?;
    let info_obj = root
        .get("info")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "missing `info` object in snapshots JSON".to_string())?;

    let mut out = BTreeMap::new();
    for (vm_name, snaps_val) in info_obj {
        let snaps_obj = snaps_val
            .as_object()
            .ok_or_else(|| format!("expected snapshot map for `{vm_name}`"))?;
        let mut vm_snaps = BTreeMap::new();
        for (snap_name, meta) in snaps_obj {
            let parent = meta
                .get("parent")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("missing `parent` in snapshots[{vm_name}.{snap_name}]"))?
                .to_string();
            let comment = meta
                .get("comment")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("missing `comment` in snapshots[{vm_name}.{snap_name}]"))?
                .to_string();
            vm_snaps.insert(snap_name.clone(), (parent, comment));
        }
        out.insert(vm_name.clone(), vm_snaps);
    }
    Ok(out)
}

/// Parses `multipass info --snapshots --format=json` (`json_formatter.cpp:63-82, 237-252`).
pub fn parse_detailed_snapshots_json(raw_json: &str) -> Result<SnapshotsDetailedMap, String> {
    let root: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|e| format!("invalid JSON: {e}"))?;
    let info_obj = root
        .get("info")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "missing `info` object in info --snapshots JSON".to_string())?;

    let mut out = BTreeMap::new();
    for (vm_name, vm_val) in info_obj {
        let snaps_obj = vm_val
            .get("snapshots")
            .and_then(|v| v.as_object())
            .ok_or_else(|| format!("missing `snapshots` object under info[{vm_name}]"))?;
        let mut vm_snaps = BTreeMap::new();
        for (snap_name, det) in snaps_obj {
            let parent = det
                .get("parent")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("missing `parent` in info[{vm_name}.{snap_name}]"))?
                .to_string();
            let comment = det
                .get("comment")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("missing `comment` in info[{vm_name}.{snap_name}]"))?
                .to_string();
            let cpu_count = det
                .get("cpu_count")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("missing `cpu_count` in info[{vm_name}.{snap_name}]"))?
                .to_string();
            let memory_size = det
                .get("memory_size")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("missing `memory_size` in info[{vm_name}.{snap_name}]"))?
                .to_string();
            let disk_space = det
                .get("disk_space")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("missing `disk_space` in info[{vm_name}.{snap_name}]"))?
                .to_string();
            let children_arr = det
                .get("children")
                .and_then(|v| v.as_array())
                .ok_or_else(|| {
                    format!("missing `children` array in info[{vm_name}.{snap_name}]")
                })?;
            let children = children_arr
                .iter()
                .map(|c| {
                    c.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| format!("non-string child in info[{vm_name}.{snap_name}]"))
                })
                .collect::<Result<BTreeSet<_>, _>>()?;

            vm_snaps.insert(
                snap_name.clone(),
                DetailedSnapshotObs {
                    parent,
                    comment,
                    children,
                    cpu_count,
                    memory_size,
                    disk_space,
                },
            );
        }
        out.insert(vm_name.clone(), vm_snaps);
    }
    Ok(out)
}
