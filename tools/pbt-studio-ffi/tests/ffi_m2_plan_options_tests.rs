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

use multipass_pbt::trace::TraceArtifact;
use multipass_pbt_studio_ffi::api::{ActionSpecDto, StudioSession};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_path(name: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir()
        .join(format!("pbt_studio_ffi_m2_{name}_{nanos}.json"))
        .display()
        .to_string()
}

#[test]
fn manual_plan_random_add_configure_reorder_duplicate_remove_and_step_state_preview() {
    let session = StudioSession::new();
    let snap = session.get_plan_snapshot(None).expect("initial snapshot");
    assert_eq!(snap.tests.len(), 1);
    let initial_rev = snap.plan_revision;

    // 1. Random "+ Add" using first legal launch schema.
    let detail = snap.selected_test.expect("selected test");
    let launch_schema = detail
        .legal_next_schemas
        .iter()
        .find(|s| s.family == "launch" && s.scenario_class == "Valid")
        .expect("valid launch schema");
    let snap = session
        .append_random_schema_action(0, launch_schema.schema_index)
        .expect("random add launch");
    assert!(snap.plan_revision > initial_rev);
    let detail = snap.selected_test.expect("detail after launch");
    assert_eq!(detail.steps.len(), 1);
    assert!(detail.steps[0].is_legal);
    assert_eq!(detail.steps[0].predicted_vms.len(), 1);
    let vm_name = detail.steps[0].predicted_vms[0].name.clone();

    // 2. Preview & append configured Stop action on that VM.
    let stop_action = ActionSpecDto {
        family: "stop".to_string(),
        vm: String::new(),
        destination_name: None,
        target_all: false,
        target_names: vec![vm_name.clone()],
        cpus: 1,
        memory_mib: 768,
        disk_mib: 5120,
        force: false,
        running_only: false,
        snapshot_name: None,
        comment: None,
        restart: false,
        destructive: false,
    };
    let preview = session
        .preview_configured_action(0, stop_action.clone())
        .expect("preview stop");
    assert!(preview.is_legal);
    assert_eq!(preview.predicted_outcome, "Success");

    let snap = session
        .append_configured_action(0, stop_action)
        .expect("append stop");
    let detail = snap.selected_test.expect("detail after stop");
    assert_eq!(detail.steps.len(), 2);
    // Clickable step state preview: step 0 has Running, step 1 has Stopped.
    assert_eq!(detail.steps[0].predicted_vms[0].state, "Running");
    assert_eq!(detail.steps[1].predicted_vms[0].state, "Stopped");

    // 2b. Verify `clone` schema preview & configured append on the stopped VM.
    assert!(
        detail
            .legal_next_schemas
            .iter()
            .any(|s| s.family == "clone" && s.scenario_class == "Valid")
    );
    let clone_action = ActionSpecDto {
        family: "clone".to_string(),
        vm: vm_name.clone(),
        destination_name: Some("cloned-vm".to_string()),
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
    };
    let clone_preview = session
        .preview_configured_action(0, clone_action.clone())
        .expect("preview clone");
    assert!(clone_preview.is_legal);
    assert_eq!(clone_preview.predicted_outcome, "Success");
    let snap = session
        .append_configured_action(0, clone_action)
        .expect("append clone");
    let detail = snap.selected_test.expect("detail after clone");
    assert_eq!(detail.steps.len(), 3);
    assert_eq!(detail.steps[2].predicted_vms.len(), 2);
    // Remove the clone step so the reorder test below runs on the original 2-step sequence.
    let snap = session.remove_plan_step(0, 2).expect("remove clone step");
    assert_eq!(snap.selected_test.expect("detail").steps.len(), 2);

    // 3. Reorder step 1 up -> Stop runs before Launch -> prediction changes to Rejected(MissingInstance).
    let snap = session.move_plan_step(0, 1, true).expect("move up");
    let detail = snap.selected_test.expect("detail after reorder");
    assert!(detail.steps[0].cli_command.starts_with("multipass stop"));

    // 4. Duplicate & remove planned test.
    let snap = session.duplicate_planned_test(0).expect("duplicate");
    assert_eq!(snap.tests.len(), 2);
    assert!(snap.tests[1].name.contains("(copy)"));
    let snap = session.remove_planned_test(1).expect("remove");
    assert_eq!(snap.tests.len(), 1);

    // 5. Remove step 0 -> back to 1 step.
    let snap = session.remove_plan_step(0, 0).expect("remove step");
    assert_eq!(snap.selected_test.expect("detail").steps.len(), 1);

    session.shutdown().expect("shutdown");
}

#[test]
fn generated_suite_preserves_independent_seeds_and_clears_provenance_on_edit() {
    let session = StudioSession::new();
    let snap = session
        .generate_suite_into_plan(2026, 2, 8, "coverage_guided".to_string())
        .expect("generate suite");
    // 1 initial manual test + 2 generated tests.
    assert_eq!(snap.tests.len(), 3);
    let suite = snap.last_suite_summary.expect("suite summary");
    assert_eq!(suite.generated_count, 2);
    assert!(suite.total_steps > 0);
    assert!(suite.unique_atoms_covered > 0);

    let gen1_seed = snap.tests[1].generation_seed.expect("gen1 seed");
    let gen2_seed = snap.tests[2].generation_seed.expect("gen2 seed");
    assert_ne!(gen1_seed, gen2_seed);
    assert!(snap.tests[1].edited_from_seed.is_none());

    // Edit generated test #1 by removing its last step -> generation_seed cleared,
    // edited_from_seed preserved for read-only provenance.
    let last_step = snap.tests[1].step_count - 1;
    let edited = session
        .remove_plan_step(1, last_step)
        .expect("edit generated test");
    assert!(edited.tests[1].generation_seed.is_none());
    assert_eq!(edited.tests[1].edited_from_seed, Some(gen1_seed));

    // Save edited test -> canonical TraceArtifact must have generation == None.
    let out_path = temp_path("edited_gen");
    session
        .save_planned_test(1, out_path.clone())
        .expect("save edited planned test");
    let reloaded = TraceArtifact::load_validated(std::path::Path::new(&out_path))
        .expect("reload saved planned test");
    assert!(reloaded.generation.is_none());
    let _ = std::fs::remove_file(&out_path);

    session.shutdown().expect("shutdown");
}

#[test]
fn model_config_options_validate_and_apply_to_tests() {
    let session = StudioSession::new();
    let mut cfg = session
        .get_default_model_config()
        .expect("get default config");
    assert!(cfg.validation_error.is_none());

    // Invalid config (min_cpus > max_cpus) reports validation_error and blocks apply.
    cfg.min_cpus = 8;
    cfg.max_cpus = 2;
    let saved_invalid = session
        .set_default_model_config(cfg.clone())
        .expect("set invalid config");
    assert!(saved_invalid.validation_error.is_some());
    assert!(session.apply_model_config_to_test(0, cfg.clone()).is_err());

    // Valid custom config applies to all tests.
    cfg.min_cpus = 1;
    cfg.max_cpus = 4;
    cfg.max_instances = 5;
    cfg.supports_suspend = false;
    let snap = session
        .apply_model_config_to_all_tests(cfg)
        .expect("apply to all");
    assert_eq!(snap.default_config.max_instances, 5);
    assert!(!snap.default_config.supports_suspend);
    let detail = snap.selected_test.expect("selected test");
    assert_eq!(detail.config.max_instances, 5);
    assert!(!detail.config.supports_suspend);

    // Reset restores defaults.
    let reset = session
        .reset_default_model_config()
        .expect("reset default config");
    assert!(reset.validation_error.is_none());
    assert!(reset.supports_suspend);

    session.shutdown().expect("shutdown");
}
