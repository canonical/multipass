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

use crate::engine::diagnostics::{CommandTimingTable, TraceDocument};
use multipass_pbt::trace::{FailureSignature, TraceArtifact, TraceStatus};
use std::collections::VecDeque;
use std::sync::Arc;

pub const DEFAULT_MAX_RECENT_RUNS: usize = 50;
pub const DEFAULT_MAX_RETAINED_FAILURES: usize = 20;
pub const DEFAULT_MAX_RETAINED_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct RunHistoryEntry {
    pub run_number: usize,
    pub test_name: String,
    pub cycle: usize,
    pub status: TraceStatus,
    pub failure_signature: Option<FailureSignature>,
    pub executed_steps: usize,
    pub total_actions: usize,
    pub total_duration_ms: u64,
    pub estimated_bytes: usize,
    /// Shared `Arc<TraceArtifact>` (single allocation per run, evicted to `None` when over budget).
    pub trace: Option<Arc<TraceArtifact>>,
}

#[derive(Debug, Clone, Default)]
pub struct CumulativeCounters {
    pub total_runs: usize,
    pub passed_runs: usize,
    pub failed_runs: usize,
    pub infra_error_runs: usize,
    pub cancelled_runs: usize,
    pub total_commands_executed: usize,
    pub total_duration_ms: u64,
    pub evicted_detail_count: usize,
}

/// Count- and byte-bounded execution history keeping cumulative counters independent of eviction,
/// retaining failing artifacts separately from passing runs, and keeping an oversized failure as
/// the active saveable artifact rather than evicting it before the user can save it.
#[derive(Debug)]
pub struct BoundedRunHistory {
    pub max_recent_runs: usize,
    pub max_retained_failures: usize,
    pub max_retained_bytes: usize,
    pub counters: CumulativeCounters,
    pub recent_runs: VecDeque<RunHistoryEntry>,
    pub retained_failures: VecDeque<RunHistoryEntry>,
    /// Active failure held open for inspection/saving even if it alone exceeds `max_retained_bytes`.
    pub active_oversized_failure: Option<RunHistoryEntry>,
    pub retained_bytes: usize,
}

impl Default for BoundedRunHistory {
    fn default() -> Self {
        Self::with_limits(
            DEFAULT_MAX_RECENT_RUNS,
            DEFAULT_MAX_RETAINED_FAILURES,
            DEFAULT_MAX_RETAINED_BYTES,
        )
    }
}

impl BoundedRunHistory {
    pub fn with_limits(
        max_recent_runs: usize,
        max_retained_failures: usize,
        max_retained_bytes: usize,
    ) -> Self {
        Self {
            max_recent_runs: max_recent_runs.max(1),
            max_retained_failures: max_retained_failures.max(1),
            max_retained_bytes: max_retained_bytes.max(1024),
            counters: CumulativeCounters::default(),
            recent_runs: VecDeque::new(),
            retained_failures: VecDeque::new(),
            active_oversized_failure: None,
            retained_bytes: 0,
        }
    }

    pub fn record_run(
        &mut self,
        test_name: impl Into<String>,
        cycle: usize,
        trace: Arc<TraceArtifact>,
    ) -> RunHistoryEntry {
        self.counters.total_runs += 1;
        match trace.status {
            TraceStatus::Passed => self.counters.passed_runs += 1,
            TraceStatus::Failed => self.counters.failed_runs += 1,
            TraceStatus::InfrastructureError => self.counters.infra_error_runs += 1,
            TraceStatus::Cancelled => self.counters.cancelled_runs += 1,
            TraceStatus::Planned => {}
        }
        self.counters.total_commands_executed += trace.steps.len();
        self.counters.total_duration_ms = self
            .counters
            .total_duration_ms
            .saturating_add(trace.total_duration_ms);

        let est_bytes = estimate_trace_bytes(&trace);
        let entry = RunHistoryEntry {
            run_number: self.counters.total_runs,
            test_name: test_name.into(),
            cycle,
            status: trace.status,
            failure_signature: trace.failure_signature.clone(),
            executed_steps: trace.steps.len(),
            total_actions: trace.actions.len(),
            total_duration_ms: trace.total_duration_ms,
            estimated_bytes: est_bytes,
            trace: Some(Arc::clone(&trace)),
        };

        let is_failure = matches!(
            trace.status,
            TraceStatus::Failed | TraceStatus::InfrastructureError
        );

        // If a single failing trace exceeds the entire byte budget, keep it accessible as
        // `active_oversized_failure` so the user can inspect and save it before eviction.
        if is_failure && est_bytes > self.max_retained_bytes {
            self.active_oversized_failure = Some(entry.clone());
            let mut summary_only = entry.clone();
            summary_only.trace = None;
            self.push_recent(summary_only);
            return entry;
        }

        if is_failure {
            let mut fail_entry = entry.clone();
            if self.retained_failures.len() >= self.max_retained_failures
                && let Some(evicted) = self.retained_failures.pop_front()
                && evicted.trace.is_some()
            {
                self.retained_bytes = self.retained_bytes.saturating_sub(evicted.estimated_bytes);
                self.counters.evicted_detail_count += 1;
            }
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(fail_entry.estimated_bytes);
            self.retained_failures.push_back(fail_entry.clone());
            // Keep a lightweight summary in recent_runs sharing the same Arc without double-counting bytes.
            fail_entry.trace = Some(Arc::clone(&trace));
            self.push_recent_no_byte_charge(fail_entry);
        } else {
            self.retained_bytes = self.retained_bytes.saturating_add(entry.estimated_bytes);
            self.push_recent(entry.clone());
        }

        self.enforce_byte_budget();
        entry
    }

    fn push_recent(&mut self, entry: RunHistoryEntry) {
        if self.recent_runs.len() >= self.max_recent_runs
            && let Some(evicted) = self.recent_runs.pop_front()
            && evicted.trace.is_some()
            && !matches!(
                evicted.status,
                TraceStatus::Failed | TraceStatus::InfrastructureError
            )
        {
            self.retained_bytes = self.retained_bytes.saturating_sub(evicted.estimated_bytes);
            self.counters.evicted_detail_count += 1;
        }
        self.recent_runs.push_back(entry);
    }

    fn push_recent_no_byte_charge(&mut self, entry: RunHistoryEntry) {
        if self.recent_runs.len() >= self.max_recent_runs
            && let Some(evicted) = self.recent_runs.pop_front()
            && evicted.trace.is_some()
            && !matches!(
                evicted.status,
                TraceStatus::Failed | TraceStatus::InfrastructureError
            )
        {
            self.retained_bytes = self.retained_bytes.saturating_sub(evicted.estimated_bytes);
            self.counters.evicted_detail_count += 1;
        }
        self.recent_runs.push_back(entry);
    }

    fn enforce_byte_budget(&mut self) {
        // First evict trace payloads from oldest non-failure recent runs.
        for entry in &mut self.recent_runs {
            if self.retained_bytes <= self.max_retained_bytes {
                return;
            }
            if entry.trace.is_some()
                && !matches!(
                    entry.status,
                    TraceStatus::Failed | TraceStatus::InfrastructureError
                )
            {
                entry.trace = None;
                self.retained_bytes = self.retained_bytes.saturating_sub(entry.estimated_bytes);
                self.counters.evicted_detail_count += 1;
            }
        }

        // If still over budget, evict oldest retained failures (keeping at least the newest failure).
        while self.retained_bytes > self.max_retained_bytes && self.retained_failures.len() > 1 {
            if let Some(evicted) = self.retained_failures.pop_front() {
                if evicted.trace.is_some() {
                    self.retained_bytes =
                        self.retained_bytes.saturating_sub(evicted.estimated_bytes);
                    self.counters.evicted_detail_count += 1;
                }
                for recent in &mut self.recent_runs {
                    if recent.run_number == evicted.run_number {
                        recent.trace = None;
                    }
                }
            }
        }
    }

    pub fn clear(&mut self) {
        self.counters = CumulativeCounters::default();
        self.recent_runs.clear();
        self.retained_failures.clear();
        self.active_oversized_failure = None;
        self.retained_bytes = 0;
    }

    pub fn document_for_entry(entry: &RunHistoryEntry) -> Option<TraceDocument> {
        let trace = entry.trace.as_ref()?;
        Some(TraceDocument::from_trace(
            Arc::clone(trace),
            format!(
                "Run #{} — {} (cycle {})",
                entry.run_number, entry.test_name, entry.cycle
            ),
            None,
        ))
    }

    pub fn timing_summary_for_retained(&self) -> Option<CommandTimingTable> {
        let latest = self
            .recent_runs
            .back()
            .and_then(|e| e.trace.as_ref())
            .or_else(|| {
                self.active_oversized_failure
                    .as_ref()
                    .and_then(|e| e.trace.as_ref())
            })?;
        Some(TraceDocument::from_trace(Arc::clone(latest), "latest", None).timing_table)
    }
}

/// Conservative memory/JSON size estimate for a `TraceArtifact` used to enforce byte budgets.
pub fn estimate_trace_bytes(trace: &TraceArtifact) -> usize {
    let mut bytes = 512 + trace.actions.len() * 128;
    for step in &trace.steps {
        bytes += 384;
        if let Some(r) = &step.receipt {
            bytes +=
                r.stdout.len() + r.stderr.len() + r.argv.iter().map(String::len).sum::<usize>();
        }
        if let Some(obs) = &step.observation {
            bytes += obs.list_entries.len() * 128
                + obs.info_entries.len() * 160
                + obs.snapshots_detailed.len() * 256
                + obs.raw_boot_ids.len() * 64;
        }
        bytes += step.mismatches.len() * 160 + step.stabilization_polls.len() * 96;
    }
    bytes
}
