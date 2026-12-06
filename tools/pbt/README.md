# Multipass Model-Based PBT (`tools/pbt` & `tools/pbt-studio`)

Model-based property-based testing (PBT) workbench for Multipass, split into two standalone Rust crates (Edition 2024, Rust 1.91):

- **`tools/pbt/` (`multipass-pbt`)** — Headless core library and CLI driver with zero GUI/windowing dependencies. Owns the formal state machine, coverage-guided generator, `TestRunner`, 5-pass `Shrinker`, `SimulatedAdapter`, and `MultipassCliAdapter`.
- **`tools/pbt-studio/` (`multipass-pbt-studio`)** — Native `egui` + `eframe` desktop Studio depending on `tools/pbt/`. Shares `TraceArtifact` JSON (`TRACE_SCHEMA_VERSION = 1`) with the CLI and keeps its engine layer (`src/engine/`) `egui`-free.

---

## Architecture & Invariants

1. **Pure 3-Stage State Machine (`tools/pbt/src/model/`)**:
   - `action_schemas(state, config)` — Pure, RNG-free enumeration of legal command schemas (`Valid`, `Idempotent`, `Negative`) across 9 modeled `CommandFamily`s: `Launch`, `Start`, `Stop`, `Suspend`, `Restart` (`--running-only`), `Snapshot` (`--name`, `--comment`, `--restart`), `Restore` (`--destructive`), `DeleteInstance` (`--force`), `DeleteSnapshot` (`--force`).
   - `predict(state, action)` — Deterministic transition predicting `ExpectedOutcome` (`Success` or typed `RejectionKind`) and next `MultipassState` (lifecycle state, `boot_era`, `ResourceSpec`, `dirty_since_snapshot`, and branching snapshot ancestry trees).
   - `compare_observation(expected_state, config, raw_observation, boot_checker)` — Verifies every observable projection (`list`, `info`, `get local.<vm>.{cpus,memory,disk}`, `snapshots`, `info --snapshots`, and kernel `/proc/sys/kernel/random/boot_id` equivalence classes).
2. **Typed Outcomes vs. Infrastructure Errors**:
   - Expected rejections (e.g., `MissingInstance`, `InvalidLifecycleState`, `MissingSnapshot`, `ConfirmationUnavailable`) are first-class modeled outcomes (`StepVerdict::Passed` when predicted).
   - Transport/timeout/JSON/daemon failures are classified as `AdapterError` (`TraceStatus::InfrastructureError`, exit code `2`) and never masked as domain rejections.
3. **Exclusive Daemon Ownership & Safety Gates**:
   - `MultipassCliAdapter::reset` runs `multipass delete --all --force` and verifies empty `list` and `snapshots`.
   - On the CLI, live execution requires `--remove-all-instances`.
   - In the Studio, **Simulator** is always the default; every live-CLI execution, replay, or shrink requires an explicit per-operation confirmation dialog bound to the exact binary path, operation, and budget, displaying `"This operation deletes all Multipass instances."`.
4. **Trace Format Compatibility (`TRACE_SCHEMA_VERSION = 1`)**:
   - The current CLI and Studio read all existing runner-produced v1 `TraceArtifact` JSON files (displaying `"not recorded"` for legacy traces lacking `step_duration_ms`/`observation_duration_ms`).
   - `TraceArtifact::validate()` enforces `steps.len() == actions.len()` whenever `status == TraceStatus::Passed` (deliberately rejecting inconsistent hand-edited files). Older v1 binaries cannot deserialize the new `TraceStatus::Cancelled` variant.

---

## Building & Running Tests

```bash
# Headless core library + CLI
cargo fmt --manifest-path tools/pbt/Cargo.toml --all -- --check
cargo clippy --manifest-path tools/pbt/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path tools/pbt/Cargo.toml

# Native desktop Studio
cargo fmt --manifest-path tools/pbt-studio/Cargo.toml --all -- --check
cargo clippy --manifest-path tools/pbt-studio/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path tools/pbt-studio/Cargo.toml
```

---

## CLI Quick Reference (`multipass-pbt`)

Exit codes: `0` = passed / reproduced / minimized; `1` = model divergence / did not reproduce; `2` = infrastructure error / invalid usage / cancelled.

```bash
# 1. Generate a deterministic offline trace plan
cargo run --manifest-path tools/pbt/Cargo.toml -- \
  generate --seed 2026 --steps 16 --output /tmp/plan.json

# 2. Run a multi-seed campaign against the Offline Simulator with a fault
cargo run --manifest-path tools/pbt/Cargo.toml -- \
  run --adapter sim --fault restore-stale-head --cases 5 --steps 20 \
      --output /tmp/failing.json

# 3. Replay a saved trace and verify the exact FailureSignature reproduces
cargo run --manifest-path tools/pbt/Cargo.toml -- \
  replay /tmp/failing.json --expect-same-failure

# 4. Shrink a failing trace to a minimal causal counterexample (5-pass shrinker)
cargo run --manifest-path tools/pbt/Cargo.toml -- \
  shrink /tmp/failing.json --output /tmp/minimized.json

# 5. Launch the native desktop Studio (optionally opening a trace directly)
cargo run --manifest-path tools/pbt-studio/Cargo.toml -- /tmp/failing.json
```

---

## Simulator Fault Catalog (`--fault <name>`)

| CLI Name | Modeled Defect |
|---|---|
| `force-stop-hang` | `stop --force` on a `Running` VM reports success while leaving the VM `Running` (models confined AppArmor `SIGKILL` denial). |
| `resume-rotates-boot-id` | Resuming a `Suspended` VM rotates kernel `boot_id` (violates same-era preservation). |
| `cold-start-reuses-boot-id` | Starting a `Stopped` VM reuses a prior era's `boot_id`. |
| `broken-snapshot-reparent` | Deleting a snapshot fails to re-parent its children to the deleted snapshot's parent. |
| `dup-restart-no-reboot` | Duplicate `snapshot --restart` skips rebooting the guest kernel. |
| `batch-swallows-missing` | Multi-target batch command silently ignores a missing instance instead of rejecting. |
| `ghost-deleted-vm` | Deleted instance still responds to `multipass info <vm>`. |
| `restart-preserves-boot-id` | `restart` reports success without rotating the guest kernel `boot_id`. |
| `restore-stale-head` | `restore` leaves the active snapshot head unchanged so a subsequent snapshot attaches to the stale parent. |

---

## Adding or Updating a Multipass Command

The model is structured so adding a new command requires touching a small, compiler-checked set of files (the shrinker and generator use generic AST hooks and contain **zero** per-variant `MultipassAction::` matches):

1. **`tools/pbt/src/model/action.rs`**: Add the `CommandFamily` and `MultipassAction` variant, CLI formatting (`to_cli_args`), shorthand parsing (`parse_flexible`), and generic shrinker hooks (`target_ref`, `targets_vm`, `target_selector`, `with_target_selector`, `without_vm`, `visit_identifiers`, `map_identifiers`, `with_minimal_resources`, `without_optional_metadata`, `without_redundant_flags`).
2. **`tools/pbt/src/model/schema.rs`**: Add the `ActionSchema` variant and exhaustive `InstantiationSource` arm (used by both RNG sampling and deterministic `instantiate_probe`).
3. **`tools/pbt/src/model/legality.rs`**: Add schema generation in `action_schemas` and legality rules in `check_action_legality`.
4. **`tools/pbt/src/model/predict.rs`**: Implement the pure state transition and error precedence in `predict`.
5. **`tools/pbt/src/generation/coverage.rs`**: Add exhaustive `transition_atoms` coverage for the new command.
6. **`tools/pbt/src/adapter/simulator.rs`**: Implement independent `boot_id`/state simulation (without deriving simulated UUIDs from `predict`'s `boot_era`).
7. **Tests**: Extend `tools/pbt/tests/model_tests.rs`, `runner_tests.rs`, `generator_tests.rs`, `shrinker_tests.rs`, and `fake_cli_tests.rs`.
