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

use anyhow::{Context, bail};
use clap::{Arg, ArgAction, ArgMatches, Command};
use multipass_pbt::adapter::cli::{
    CliConfig, DEFAULT_COMMAND_TIMEOUT_MS, DEFAULT_MAX_OUTPUT_BYTES, DEFAULT_SSH_STABILIZATION_MS,
    MultipassCliAdapter,
};
use multipass_pbt::adapter::{SimulatedAdapter, SimulatorFault};
use multipass_pbt::cli_probe::{
    CliProbeConfig, StepSession, collect_observation, execute_and_verify_step, reset_daemon_all,
};
use multipass_pbt::generation::{
    CampaignConfig, CampaignRunner, CampaignSummary, ExplorationStrategy, Generator,
    GeneratorConfig, ScenarioWeights,
};
use multipass_pbt::model::{
    ModelConfig, MultipassAction, action_schemas, compare_observation, instantiate, predict,
};
use multipass_pbt::runner::{CleanupPolicy, RunnerOptions, TestRunner};
use multipass_pbt::shrink::{
    DEFAULT_CLI_MAX_REPLAYS, DEFAULT_SIM_MAX_REPLAYS, ShrinkConfig, ShrinkOutcome, ShrinkSummary,
    Shrinker,
};
use multipass_pbt::trace::{TraceArtifact, TraceStatus};
use rand::{SeedableRng, rngs::StdRng};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;
use std::time::Duration;

fn append_model_args(cmd: Command) -> Command {
    cmd.arg(
        Arg::new("max-instances")
            .long("max-instances")
            .default_value("4")
            .value_parser(clap::value_parser!(usize))
            .help("Upper bound on total existing instances"),
    )
    .arg(
        Arg::new("max-running")
            .long("max-running")
            .default_value("2")
            .value_parser(clap::value_parser!(usize))
            .help("Upper bound on concurrently running instances"),
    )
    .arg(
        Arg::new("max-snapshots")
            .long("max-snapshots")
            .default_value("3")
            .value_parser(clap::value_parser!(usize))
            .help("Upper bound on active snapshots per instance"),
    )
    .arg(
        Arg::new("image")
            .long("image")
            .default_value("noble")
            .help("Pinned image passed to `multipass launch`"),
    )
    .arg(
        Arg::new("no-suspend")
            .long("no-suspend")
            .action(ArgAction::SetTrue)
            .help("Disable `suspend` capability in the model"),
    )
    .arg(
        Arg::new("no-snapshots")
            .long("no-snapshots")
            .action(ArgAction::SetTrue)
            .help("Disable `snapshot` capability in the model"),
    )
    .arg(
        Arg::new("no-multi-target")
            .long("no-multi-target")
            .action(ArgAction::SetTrue)
            .help("Disable 2-VM batch actions and `--all` selectors"),
    )
    .arg(
        Arg::new("no-idempotent")
            .long("no-idempotent")
            .action(ArgAction::SetTrue)
            .help("Disable valid no-op idempotent schemas"),
    )
    .arg(
        Arg::new("no-negative")
            .long("no-negative")
            .action(ArgAction::SetTrue)
            .help("Disable expected-rejection negative schemas"),
    )
}

fn append_sampler_args(cmd: Command) -> Command {
    cmd.arg(
        Arg::new("seed")
            .long("seed")
            .value_name("U64")
            .value_parser(clap::value_parser!(u64))
            .help("64-bit RNG seed (defaults to fresh OS entropy if omitted)"),
    )
    .arg(
        Arg::new("steps")
            .long("steps")
            .value_name("COUNT")
            .default_value("30")
            .value_parser(clap::value_parser!(usize))
            .help("Number of actions to generate per test case (>= 1)"),
    )
    .arg(
        Arg::new("strategy")
            .long("strategy")
            .value_name("STRATEGY")
            .default_value("coverage")
            .value_parser(["coverage", "balanced"])
            .help("Hierarchical selection mode (`coverage` or `balanced`)"),
    )
    .arg(
        Arg::new("weights")
            .long("weights")
            .value_name("VALID,IDEMPOTENT,NEGATIVE")
            .default_value("75,10,15")
            .help("Comma-separated ScenarioClass weights (e.g. `75,10,15`)"),
    )
}

fn build_cli() -> Command {
    let session_arg = Arg::new("session")
        .long("session")
        .value_name("FILE")
        .default_value("/tmp/multipass-pbt-session.json")
        .help("Path to the persistent JSON model session file");

    let bin_arg = Arg::new("multipass-bin")
        .long("multipass-bin")
        .value_name("PATH")
        .default_value("multipass")
        .help("Path to the `multipass` CLI executable");

    let step_cmd = Command::new("step")
        .about("Drive and verify the Multipass state-machine model one step at a time")
        .subcommand_required(true)
        .subcommand(
            append_model_args(
                Command::new("init")
                    .about("Initialize a fresh session at s0 (optionally wiping live daemon first)")
                    .arg(session_arg.clone())
                    .arg(bin_arg.clone()),
            )
            .arg(
                Arg::new("offline")
                    .long("offline")
                    .action(ArgAction::SetTrue)
                    .help("Initialize session file only without invoking `multipass`"),
            )
            .arg(
                Arg::new("remove-all-instances")
                    .long("remove-all-instances")
                    .action(ArgAction::SetTrue)
                    .help("Confirm running `multipass delete --all --force` on live daemon"),
            ),
        )
        .subcommand(
            Command::new("status")
                .about("Print current modeled state and history summary")
                .arg(session_arg.clone()),
        )
        .subcommand(
            Command::new("schemas")
                .about("List all pure ActionSchemas available from the current state")
                .arg(session_arg.clone())
                .arg(
                    Arg::new("sample-seed")
                        .long("sample-seed")
                        .value_parser(clap::value_parser!(u64))
                        .help("Optional seed to preview one instantiated concrete action per schema"),
                ),
        )
        .subcommand(
            Command::new("preview")
                .about("Dry-run `predict(state, action)` without executing or mutating session")
                .arg(session_arg.clone())
                .arg(
                    Arg::new("action")
                        .required(true)
                        .help("Action shorthand (e.g. \"launch pbt-a1 --cpus 2 --memory 1024M --disk 5120M\") or JSON"),
                ),
        )
        .subcommand(
            Command::new("apply")
                .about("Execute one or more concrete actions sequentially against `multipass`, verifying all observables after EACH step")
                .arg(session_arg.clone())
                .arg(bin_arg.clone())
                .arg(
                    Arg::new("action")
                        .required(true)
                        .num_args(1..)
                        .help("One or more action shorthands or JSON strings executed and verified sequentially"),
                ),
        )
        .subcommand(
            Command::new("observe")
                .about("Re-observe the live `multipass` daemon and compare against current session state")
                .arg(session_arg)
                .arg(bin_arg.clone()),
        );

    let generate_cmd = append_model_args(append_sampler_args(
        Command::new("generate")
            .about("Generate a deterministic planned TraceArtifact JSON offline from s0"),
    ))
    .arg(
        Arg::new("output")
            .long("output")
            .value_name("FILE")
            .required(true)
            .help("Path to write the generated planned TraceArtifact JSON"),
    )
    .arg(
        Arg::new("coverage-output")
            .long("coverage-output")
            .value_name("FILE")
            .help("Optional path to write the predicted CoverageReport JSON"),
    );

    let run_cmd = append_model_args(append_sampler_args(
        Command::new("run")
            .about("Generate and execute one or more seeded PBT cases against Simulator or CLI"),
    ))
    .arg(
        Arg::new("cases")
            .long("cases")
            .value_name("COUNT")
            .default_value("1")
            .value_parser(clap::value_parser!(usize))
            .help("Number of seeded test cases to run sequentially (>= 1)"),
    )
    .arg(
        Arg::new("adapter")
            .long("adapter")
            .value_name("ADAPTER")
            .default_value("sim")
            .value_parser(["sim", "cli"])
            .help("Execution backend (`sim` for in-memory simulator, `cli` for live `multipass`)"),
    )
    .arg(
        Arg::new("fault")
            .long("fault")
            .value_name("FAULT_NAME")
            .help("Simulator fault (`none` or one of the 9 fault names; `--adapter sim` only)"),
    )
    .arg(bin_arg.clone())
    .arg(
        Arg::new("command-timeout-ms")
            .long("command-timeout-ms")
            .value_name("MS")
            .value_parser(clap::value_parser!(u64))
            .help("CLI per-command wall-clock timeout in milliseconds"),
    )
    .arg(
        Arg::new("ssh-stabilization-ms")
            .long("ssh-stabilization-ms")
            .value_name("MS")
            .value_parser(clap::value_parser!(u64))
            .help("CLI SSH stabilization deadline in milliseconds"),
    )
    .arg(
        Arg::new("max-output-bytes")
            .long("max-output-bytes")
            .value_name("BYTES")
            .value_parser(clap::value_parser!(usize))
            .help("CLI per-stream captured payload limit in bytes"),
    )
    .arg(
        Arg::new("remove-all-instances")
            .long("remove-all-instances")
            .action(ArgAction::SetTrue)
            .help(
                "Required when `--adapter cli`: confirms `multipass delete --all --force` on reset",
            ),
    )
    .arg(
        Arg::new("cleanup")
            .long("cleanup")
            .value_name("POLICY")
            .default_value("always")
            .value_parser(["always", "on-success", "never"])
            .help("Post-case reset policy (`always`, `on-success`, or `never`)"),
    )
    .arg(
        Arg::new("output")
            .long("output")
            .value_name("FILE")
            .help("Write failing TraceArtifact (or final passing TraceArtifact) JSON to FILE"),
    )
    .arg(
        Arg::new("campaign-output")
            .long("campaign-output")
            .value_name("FILE")
            .help("Write CampaignSummary + executed CoverageReport JSON to FILE"),
    );

    let replay_cmd = Command::new("replay")
        .about("Replay a planned or previously executed TraceArtifact JSON from s0")
        .arg(
            Arg::new("trace")
                .value_name("TRACE_FILE")
                .required(true)
                .help("Path to the input TraceArtifact JSON file"),
        )
        .arg(
            Arg::new("adapter")
                .long("adapter")
                .value_name("ADAPTER")
                .default_value("sim")
                .value_parser(["sim", "cli"])
                .help("Execution backend (`sim` for in-memory simulator, `cli` for live `multipass`)"),
        )
        .arg(
            Arg::new("fault")
                .long("fault")
                .value_name("FAULT_NAME")
                .help("Simulator fault override (`none` to clear recorded fault, or a fault name)"),
        )
        .arg(bin_arg.clone())
        .arg(
            Arg::new("command-timeout-ms")
                .long("command-timeout-ms")
                .value_name("MS")
                .value_parser(clap::value_parser!(u64))
                .help("Override CLI per-command wall-clock timeout in milliseconds"),
        )
        .arg(
            Arg::new("ssh-stabilization-ms")
                .long("ssh-stabilization-ms")
                .value_name("MS")
                .value_parser(clap::value_parser!(u64))
                .help("Override CLI SSH stabilization deadline in milliseconds"),
        )
        .arg(
            Arg::new("max-output-bytes")
                .long("max-output-bytes")
                .value_name("BYTES")
                .value_parser(clap::value_parser!(usize))
                .help("Override CLI per-stream captured payload limit in bytes"),
        )
        .arg(
            Arg::new("remove-all-instances")
                .long("remove-all-instances")
                .action(ArgAction::SetTrue)
                .help("Required when `--adapter cli`: confirms `multipass delete --all --force` on reset"),
        )
        .arg(
            Arg::new("cleanup")
                .long("cleanup")
                .value_name("POLICY")
                .default_value("always")
                .value_parser(["always", "on-success", "never"])
                .help("Post-run reset policy (`always`, `on-success`, or `never`)"),
        )
        .arg(
            Arg::new("expect-same-failure")
                .long("expect-same-failure")
                .action(ArgAction::SetTrue)
                .help("Exit 0 iff the replay reproduces the input trace's recorded `failure_signature`"),
        )
        .arg(
            Arg::new("output")
                .long("output")
                .value_name("FILE")
                .help("Write the resulting executed TraceArtifact JSON to FILE"),
        );

    let shrink_cmd = Command::new("shrink")
        .about("Minimize a failing TraceArtifact JSON while preserving its exact FailureSignature")
        .arg(
            Arg::new("trace")
                .value_name("TRACE_FILE")
                .required(true)
                .help("Path to the failing input TraceArtifact JSON file"),
        )
        .arg(
            Arg::new("output")
                .long("output")
                .value_name("FILE")
                .required(true)
                .help("Path to write the minimized executed TraceArtifact JSON"),
        )
        .arg(
            Arg::new("summary-output")
                .long("summary-output")
                .value_name("FILE")
                .help("Optional path to write the ShrinkSummary JSON"),
        )
        .arg(
            Arg::new("adapter")
                .long("adapter")
                .value_name("ADAPTER")
                .default_value("sim")
                .value_parser(["sim", "cli"])
                .help("Execution backend (`sim` for in-memory simulator, `cli` for live `multipass`)"),
        )
        .arg(
            Arg::new("fault")
                .long("fault")
                .value_name("FAULT_NAME")
                .help("Simulator fault override (`none` to clear recorded fault, or a fault name)"),
        )
        .arg(
            Arg::new("max-replays")
                .long("max-replays")
                .value_name("COUNT")
                .value_parser(clap::value_parser!(usize))
                .help("Maximum candidate replays (default: 200 on `sim`, 50 on `cli`; >= 1)"),
        )
        .arg(
            Arg::new("allow-infra-shrink")
                .long("allow-infra-shrink")
                .action(ArgAction::SetTrue)
                .help("Allow shrinking StepMutation / StepObservation AdapterInfrastructure failures"),
        )
        .arg(bin_arg)
        .arg(
            Arg::new("command-timeout-ms")
                .long("command-timeout-ms")
                .value_name("MS")
                .value_parser(clap::value_parser!(u64))
                .help("Override CLI per-command wall-clock timeout in milliseconds"),
        )
        .arg(
            Arg::new("ssh-stabilization-ms")
                .long("ssh-stabilization-ms")
                .value_name("MS")
                .value_parser(clap::value_parser!(u64))
                .help("Override CLI SSH stabilization deadline in milliseconds"),
        )
        .arg(
            Arg::new("max-output-bytes")
                .long("max-output-bytes")
                .value_name("BYTES")
                .value_parser(clap::value_parser!(usize))
                .help("Override CLI per-stream captured payload limit in bytes"),
        )
        .arg(
            Arg::new("remove-all-instances")
                .long("remove-all-instances")
                .action(ArgAction::SetTrue)
                .help("Required when `--adapter cli`: confirms `multipass delete --all --force` on reset"),
        )
        .arg(
            Arg::new("cleanup")
                .long("cleanup")
                .value_name("POLICY")
                .default_value("always")
                .value_parser(["always", "on-success", "never"])
                .help("Post-replay reset policy (`always`, `on-success`, or `never`)"),
        );

    Command::new("multipass-pbt")
        .version("0.1.0")
        .about("Model-based property-based testing library and CLI driver for Multipass")
        .subcommand_required(true)
        .subcommand(step_cmd)
        .subcommand(generate_cmd)
        .subcommand(run_cmd)
        .subcommand(replay_cmd)
        .subcommand(shrink_cmd)
}

fn main() -> ExitCode {
    let matches = build_cli().get_matches();
    match dispatch(&matches) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::from(2)
        }
    }
}

fn bool_to_exit(ok: bool) -> ExitCode {
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn dispatch(matches: &ArgMatches) -> anyhow::Result<ExitCode> {
    match matches.subcommand() {
        Some(("step", step_m)) => dispatch_step(step_m).map(bool_to_exit),
        Some(("generate", gen_m)) => cmd_generate(gen_m),
        Some(("run", run_m)) => cmd_run(run_m),
        Some(("replay", replay_m)) => cmd_replay(replay_m),
        Some(("shrink", shrink_m)) => cmd_shrink(shrink_m),
        _ => unreachable!(),
    }
}

fn dispatch_step(matches: &ArgMatches) -> anyhow::Result<bool> {
    match matches.subcommand() {
        Some(("init", m)) => cmd_step_init(m),
        Some(("status", m)) => cmd_step_status(m),
        Some(("schemas", m)) => cmd_step_schemas(m),
        Some(("preview", m)) => cmd_step_preview(m),
        Some(("apply", m)) => cmd_step_apply(m),
        Some(("observe", m)) => cmd_step_observe(m),
        _ => unreachable!(),
    }
}

fn extract_model_config(m: &ArgMatches) -> ModelConfig {
    ModelConfig {
        max_instances: *m.get_one::<usize>("max-instances").expect("defaulted"),
        max_running_instances: *m.get_one::<usize>("max-running").expect("defaulted"),
        max_snapshots_per_vm: *m.get_one::<usize>("max-snapshots").expect("defaulted"),
        pinned_image: m.get_one::<String>("image").expect("defaulted").clone(),
        supports_suspend: !m.get_flag("no-suspend"),
        supports_snapshots: !m.get_flag("no-snapshots"),
        enable_multi_target: !m.get_flag("no-multi-target"),
        include_idempotent: !m.get_flag("no-idempotent"),
        include_negative: !m.get_flag("no-negative"),
        ..ModelConfig::default()
    }
}

fn write_json_pretty<T: serde::Serialize>(path: &Path, value: &T) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let formatted = serde_json::to_string_pretty(value)?;
    fs::write(path, format!("{formatted}\n"))?;
    Ok(())
}

fn cmd_generate(m: &ArgMatches) -> anyhow::Result<ExitCode> {
    let model_config = extract_model_config(m);
    let seed = m
        .get_one::<u64>("seed")
        .copied()
        .unwrap_or_else(rand::random::<u64>);
    let steps = *m.get_one::<usize>("steps").expect("defaulted");
    let strategy =
        ExplorationStrategy::from_str(m.get_one::<String>("strategy").expect("defaulted"))?;
    let weights = ScenarioWeights::from_str(m.get_one::<String>("weights").expect("defaulted"))
        .map_err(anyhow::Error::msg)?;

    let gen_cfg = GeneratorConfig {
        seed,
        steps,
        strategy,
        weights,
        campaign_base_seed: None,
        case_index: None,
    };

    let (trace, coverage) = Generator::generate_trace(&model_config, &gen_cfg)?;
    let out_path = PathBuf::from(m.get_one::<String>("output").expect("required"));
    trace
        .save(&out_path)
        .with_context(|| format!("failed to write planned trace {}", out_path.display()))?;

    if let Some(cov_file) = m.get_one::<String>("coverage-output") {
        let cov_path = PathBuf::from(cov_file);
        write_json_pretty(&cov_path, &coverage)
            .with_context(|| format!("failed to write coverage report {}", cov_path.display()))?;
    }

    println!(
        "Generated planned trace: seed={seed}, strategy={strategy}, weights={weights}, actions={}, unique_planned_atoms={} -> {}",
        trace.actions.len(),
        coverage.planned_atoms.len(),
        out_path.display(),
    );
    Ok(ExitCode::SUCCESS)
}

fn cmd_run(m: &ArgMatches) -> anyhow::Result<ExitCode> {
    let model_config = extract_model_config(m);
    let base_seed = m
        .get_one::<u64>("seed")
        .copied()
        .unwrap_or_else(rand::random::<u64>);
    let cases = *m.get_one::<usize>("cases").expect("defaulted");
    let steps_per_case = *m.get_one::<usize>("steps").expect("defaulted");
    let strategy =
        ExplorationStrategy::from_str(m.get_one::<String>("strategy").expect("defaulted"))?;
    let weights = ScenarioWeights::from_str(m.get_one::<String>("weights").expect("defaulted"))
        .map_err(anyhow::Error::msg)?;
    let cleanup_policy =
        CleanupPolicy::from_str(m.get_one::<String>("cleanup").expect("defaulted"))
            .map_err(anyhow::Error::msg)?;

    let campaign_cfg = CampaignConfig {
        base_seed,
        cases,
        steps_per_case,
        strategy,
        weights,
        cleanup_policy,
    };

    // 1. Validate model and campaign config BEFORE constructing or invoking any adapter.
    campaign_cfg.validate_with_model(&model_config)?;

    let adapter_name = m.get_one::<String>("adapter").expect("defaulted").as_str();
    let (summary, trace) = match adapter_name {
        "sim" => {
            if m.contains_id("command-timeout-ms")
                || m.contains_id("ssh-stabilization-ms")
                || m.contains_id("max-output-bytes")
            {
                bail!(
                    "`--command-timeout-ms`, `--ssh-stabilization-ms`, and `--max-output-bytes` are only valid with `--adapter cli`"
                );
            }
            let fault = match m.get_one::<String>("fault").map(|s| s.trim()) {
                None | Some("none") => None,
                Some(raw) => Some(SimulatorFault::from_str(raw).map_err(anyhow::Error::msg)?),
            };
            let mut adapter = SimulatedAdapter::new(fault);
            CampaignRunner::run(&mut adapter, &model_config, &campaign_cfg)?
        }
        "cli" => {
            if m.contains_id("fault") {
                bail!("`--fault` is only valid with `--adapter sim`");
            }
            if !m.get_flag("remove-all-instances") {
                bail!(
                    "refusing to run `--adapter cli` without `--remove-all-instances` (reset executes `multipass delete --all --force`)"
                );
            }
            let command_timeout_ms = m
                .get_one::<u64>("command-timeout-ms")
                .copied()
                .unwrap_or(DEFAULT_COMMAND_TIMEOUT_MS);
            if command_timeout_ms == 0 {
                bail!("`command_timeout_ms` must be greater than 0");
            }
            let ssh_stabilization_ms = m
                .get_one::<u64>("ssh-stabilization-ms")
                .copied()
                .unwrap_or(DEFAULT_SSH_STABILIZATION_MS);
            if ssh_stabilization_ms == 0 {
                bail!("`ssh_stabilization_ms` must be greater than 0");
            }
            let max_output_bytes = m
                .get_one::<usize>("max-output-bytes")
                .copied()
                .unwrap_or(DEFAULT_MAX_OUTPUT_BYTES);
            if max_output_bytes == 0 {
                bail!("`max_output_bytes` must be greater than 0");
            }

            let cli_cfg = CliConfig {
                multipass_bin: m
                    .get_one::<String>("multipass-bin")
                    .expect("defaulted")
                    .clone(),
                command_timeout: Duration::from_millis(command_timeout_ms),
                ssh_stabilization_deadline: Duration::from_millis(ssh_stabilization_ms),
                max_output_bytes,
                ..CliConfig::default()
            };
            let mut adapter = MultipassCliAdapter::new(cli_cfg);
            CampaignRunner::run(&mut adapter, &model_config, &campaign_cfg)?
        }
        _ => unreachable!(),
    };

    print_campaign_summary(&summary, &trace);

    if let Some(out_file) = m.get_one::<String>("output") {
        let out_path = PathBuf::from(out_file);
        trace
            .save(&out_path)
            .with_context(|| format!("failed to write trace {}", out_path.display()))?;
        println!("Saved trace artifact to {}", out_path.display());
    }

    if let Some(camp_file) = m.get_one::<String>("campaign-output") {
        let camp_path = PathBuf::from(camp_file);
        summary
            .save(&camp_path)
            .with_context(|| format!("failed to write campaign summary {}", camp_path.display()))?;
        println!("Saved campaign summary to {}", camp_path.display());
    }

    match summary.status {
        TraceStatus::Passed => Ok(ExitCode::SUCCESS),
        TraceStatus::Failed => Ok(ExitCode::from(1)),
        TraceStatus::InfrastructureError | TraceStatus::Planned | TraceStatus::Cancelled => {
            Ok(ExitCode::from(2))
        }
    }
}

fn print_campaign_summary(summary: &CampaignSummary, trace: &TraceArtifact) {
    println!(
        "Campaign finished: status={}, base_seed={}, cases={}/{}, steps_verified={}, unique_verified_atoms={}, duration={} ms",
        summary.status,
        summary.base_seed,
        summary.cases_executed,
        summary.cases_requested,
        summary.coverage.steps_verified,
        summary.coverage.verified_atoms.len(),
        summary.total_duration_ms,
    );
    if summary.status != TraceStatus::Passed {
        if let (Some(case_idx), Some(seed)) = (summary.failing_case_index, summary.failing_seed) {
            eprintln!("  Failing case    : #{case_idx} (seed={seed})");
        }
        print_replay_summary(trace);
    }
}

fn session_path(m: &ArgMatches) -> PathBuf {
    PathBuf::from(m.get_one::<String>("session").expect("defaulted"))
}

fn probe_config(m: &ArgMatches) -> CliProbeConfig {
    CliProbeConfig {
        multipass_bin: m
            .get_one::<String>("multipass-bin")
            .expect("defaulted")
            .clone(),
        ..CliProbeConfig::default()
    }
}

fn cmd_replay(m: &ArgMatches) -> anyhow::Result<ExitCode> {
    let trace_path = PathBuf::from(m.get_one::<String>("trace").expect("required"));

    // 1. Validate trace schema_version and ModelConfig BEFORE constructing or invoking any adapter.
    let input_trace = TraceArtifact::load_validated(&trace_path)
        .with_context(|| format!("failed to load and validate {}", trace_path.display()))?;

    // 2. Validate `--expect-same-failure` upfront.
    let expect_same_failure = m.get_flag("expect-same-failure");
    if expect_same_failure && input_trace.failure_signature.is_none() {
        bail!(
            "cannot use `--expect-same-failure` on `{}` because its `failure_signature` is null",
            trace_path.display()
        );
    }

    let adapter_name = m.get_one::<String>("adapter").expect("defaulted").as_str();
    let cleanup_policy =
        CleanupPolicy::from_str(m.get_one::<String>("cleanup").expect("defaulted"))
            .map_err(anyhow::Error::msg)?;

    let options = RunnerOptions {
        cleanup_policy,
        generation: input_trace.generation.clone(),
    };

    // 3. Validate adapter-specific flags and run `TestRunner`.
    let result_trace = match adapter_name {
        "sim" => {
            if m.contains_id("command-timeout-ms")
                || m.contains_id("ssh-stabilization-ms")
                || m.contains_id("max-output-bytes")
            {
                bail!(
                    "`--command-timeout-ms`, `--ssh-stabilization-ms`, and `--max-output-bytes` are only valid with `--adapter cli`"
                );
            }

            let resolved_fault = match m.get_one::<String>("fault").map(|s| s.trim()) {
                Some("none") => None,
                Some(raw_fault) => {
                    Some(SimulatorFault::from_str(raw_fault).map_err(anyhow::Error::msg)?)
                }
                None => input_trace
                    .environment
                    .as_ref()
                    .and_then(|env| env.simulator_fault),
            };

            let mut adapter = SimulatedAdapter::new(resolved_fault);
            TestRunner::run_actions(
                &mut adapter,
                &input_trace.config,
                &input_trace.actions,
                &options,
            )?
        }
        "cli" => {
            if m.contains_id("fault") {
                bail!("`--fault` is only valid with `--adapter sim`");
            }
            if !m.get_flag("remove-all-instances") {
                bail!(
                    "refusing to run `--adapter cli` without `--remove-all-instances` (reset executes `multipass delete --all --force`)"
                );
            }

            let recorded_env = input_trace.environment.as_ref();
            let command_timeout_ms = m
                .get_one::<u64>("command-timeout-ms")
                .copied()
                .or_else(|| recorded_env.and_then(|e| e.command_timeout_ms))
                .unwrap_or(DEFAULT_COMMAND_TIMEOUT_MS);
            if command_timeout_ms == 0 {
                bail!("`command_timeout_ms` must be greater than 0");
            }

            let ssh_stabilization_ms = m
                .get_one::<u64>("ssh-stabilization-ms")
                .copied()
                .or_else(|| recorded_env.and_then(|e| e.ssh_stabilization_ms))
                .unwrap_or(DEFAULT_SSH_STABILIZATION_MS);
            if ssh_stabilization_ms == 0 {
                bail!("`ssh_stabilization_ms` must be greater than 0");
            }

            let max_output_bytes = m
                .get_one::<usize>("max-output-bytes")
                .copied()
                .or_else(|| recorded_env.and_then(|e| e.max_output_bytes))
                .unwrap_or(DEFAULT_MAX_OUTPUT_BYTES);
            if max_output_bytes == 0 {
                bail!("`max_output_bytes` must be greater than 0");
            }

            let cli_cfg = CliConfig {
                multipass_bin: m
                    .get_one::<String>("multipass-bin")
                    .expect("defaulted")
                    .clone(),
                command_timeout: Duration::from_millis(command_timeout_ms),
                ssh_stabilization_deadline: Duration::from_millis(ssh_stabilization_ms),
                max_output_bytes,
                ..CliConfig::default()
            };

            let mut adapter = MultipassCliAdapter::new(cli_cfg);
            TestRunner::run_actions(
                &mut adapter,
                &input_trace.config,
                &input_trace.actions,
                &options,
            )?
        }
        _ => unreachable!(),
    };

    print_replay_summary(&result_trace);

    if let Some(out_file) = m.get_one::<String>("output") {
        let out_path = PathBuf::from(out_file);
        result_trace
            .save(&out_path)
            .with_context(|| format!("failed to write output trace {}", out_path.display()))?;
        println!("Saved executed trace to {}", out_path.display());
    }

    if expect_same_failure {
        let expected_sig = input_trace
            .failure_signature
            .as_ref()
            .expect("checked non-null above");
        if result_trace.failure_signature.as_ref() == Some(expected_sig) {
            println!("REPRODUCED expected failure signature: {expected_sig}");
            Ok(ExitCode::SUCCESS)
        } else {
            eprintln!(
                "DID NOT REPRODUCE expected failure signature:\n  expected: {expected_sig}\n  actual  : {:?}",
                result_trace.failure_signature
            );
            Ok(ExitCode::from(1))
        }
    } else {
        match result_trace.status {
            TraceStatus::Passed => Ok(ExitCode::SUCCESS),
            TraceStatus::Failed => Ok(ExitCode::from(1)),
            TraceStatus::InfrastructureError | TraceStatus::Planned | TraceStatus::Cancelled => {
                Ok(ExitCode::from(2))
            }
        }
    }
}

fn print_replay_summary(trace: &TraceArtifact) {
    println!(
        "Replay finished: status={}, steps={}/{}, duration={} ms",
        trace.status,
        trace.steps.len(),
        trace.actions.len(),
        trace.total_duration_ms,
    );
    if let Some(ref setup_err) = trace.setup_error {
        eprintln!("  Setup failure [{}]: {}", setup_err.phase, setup_err.error);
    }
    for step in &trace.steps {
        let tag = if step.passed {
            "PASS"
        } else if step.adapter_error.is_some() {
            "INFRA"
        } else {
            "FAIL"
        };
        println!(
            "  [{tag}] #{:02} multipass {}",
            step.index,
            step.cli_args.join(" ")
        );
        if let Some(ref phase_err) = step.adapter_error {
            eprintln!("         [{}] {}", phase_err.phase, phase_err.error);
        }
        for mm in &step.mismatches {
            eprintln!("         * {mm}");
        }
    }
    if let Some(ref sig) = trace.failure_signature {
        eprintln!("  FailureSignature: {sig}");
    }
    if let Some(ref cleanup) = trace.cleanup
        && cleanup.attempted
        && !cleanup.succeeded
    {
        eprintln!(
            "  Cleanup error   : {}",
            cleanup.error.as_deref().unwrap_or("<unknown>")
        );
    }
}

fn cmd_shrink(m: &ArgMatches) -> anyhow::Result<ExitCode> {
    let trace_path = PathBuf::from(m.get_one::<String>("trace").expect("required"));
    let output_path = PathBuf::from(m.get_one::<String>("output").expect("required"));
    let summary_path = m.get_one::<String>("summary-output").map(PathBuf::from);

    // 1. Validate trace schema_version and ModelConfig BEFORE constructing or invoking any adapter.
    let input_trace = TraceArtifact::load_validated(&trace_path)
        .with_context(|| format!("failed to load and validate {}", trace_path.display()))?;

    let adapter_name = m.get_one::<String>("adapter").expect("defaulted").as_str();
    let cleanup_policy =
        CleanupPolicy::from_str(m.get_one::<String>("cleanup").expect("defaulted"))
            .map_err(anyhow::Error::msg)?;
    let default_max_replays = if adapter_name == "sim" {
        DEFAULT_SIM_MAX_REPLAYS
    } else {
        DEFAULT_CLI_MAX_REPLAYS
    };
    let max_replays = m
        .get_one::<usize>("max-replays")
        .copied()
        .unwrap_or(default_max_replays);

    let shrink_config = ShrinkConfig {
        max_replays,
        allow_infrastructure_failures: m.get_flag("allow-infra-shrink"),
        cleanup_policy,
    };

    // 2. Validate adapter-specific flags and run `Shrinker::shrink_trace`.
    let outcome = match adapter_name {
        "sim" => {
            if m.contains_id("command-timeout-ms")
                || m.contains_id("ssh-stabilization-ms")
                || m.contains_id("max-output-bytes")
            {
                bail!(
                    "`--command-timeout-ms`, `--ssh-stabilization-ms`, and `--max-output-bytes` are only valid with `--adapter cli`"
                );
            }

            let resolved_fault = match m.get_one::<String>("fault").map(|s| s.trim()) {
                Some("none") => None,
                Some(raw_fault) => {
                    Some(SimulatorFault::from_str(raw_fault).map_err(anyhow::Error::msg)?)
                }
                None => input_trace
                    .environment
                    .as_ref()
                    .and_then(|env| env.simulator_fault),
            };

            let mut adapter = SimulatedAdapter::new(resolved_fault);
            Shrinker::shrink_trace(&mut adapter, &input_trace, &shrink_config)?
        }
        "cli" => {
            if m.contains_id("fault") {
                bail!("`--fault` is only valid with `--adapter sim`");
            }
            if !m.get_flag("remove-all-instances") {
                bail!(
                    "refusing to run `--adapter cli` without `--remove-all-instances` (reset executes `multipass delete --all --force`)"
                );
            }

            let recorded_env = input_trace.environment.as_ref();
            let command_timeout_ms = m
                .get_one::<u64>("command-timeout-ms")
                .copied()
                .or_else(|| recorded_env.and_then(|e| e.command_timeout_ms))
                .unwrap_or(DEFAULT_COMMAND_TIMEOUT_MS);
            if command_timeout_ms == 0 {
                bail!("`command_timeout_ms` must be greater than 0");
            }

            let ssh_stabilization_ms = m
                .get_one::<u64>("ssh-stabilization-ms")
                .copied()
                .or_else(|| recorded_env.and_then(|e| e.ssh_stabilization_ms))
                .unwrap_or(DEFAULT_SSH_STABILIZATION_MS);
            if ssh_stabilization_ms == 0 {
                bail!("`ssh_stabilization_ms` must be greater than 0");
            }

            let max_output_bytes = m
                .get_one::<usize>("max-output-bytes")
                .copied()
                .or_else(|| recorded_env.and_then(|e| e.max_output_bytes))
                .unwrap_or(DEFAULT_MAX_OUTPUT_BYTES);
            if max_output_bytes == 0 {
                bail!("`max_output_bytes` must be greater than 0");
            }

            let cli_cfg = CliConfig {
                multipass_bin: m
                    .get_one::<String>("multipass-bin")
                    .expect("defaulted")
                    .clone(),
                command_timeout: Duration::from_millis(command_timeout_ms),
                ssh_stabilization_deadline: Duration::from_millis(ssh_stabilization_ms),
                max_output_bytes,
                ..CliConfig::default()
            };

            let mut adapter = MultipassCliAdapter::new(cli_cfg);
            Shrinker::shrink_trace(&mut adapter, &input_trace, &shrink_config)?
        }
        _ => unreachable!(),
    };

    match outcome {
        ShrinkOutcome::AbortedWithoutIncumbent { error, summary, .. } => {
            if let Some(ref sp) = summary_path {
                summary
                    .save(sp)
                    .with_context(|| format!("failed to write shrink summary {}", sp.display()))?;
            }
            eprintln!(
                "Shrink aborted during baseline without verified incumbent [{}]: {}",
                error.phase, error.error
            );
            Ok(ExitCode::from(2))
        }
        ShrinkOutcome::BaselineNotReproducible {
            last_attempt,
            summary,
        } => {
            if let Some(ref sp) = summary_path {
                summary
                    .save(sp)
                    .with_context(|| format!("failed to write shrink summary {}", sp.display()))?;
            }
            eprintln!(
                "DID NOT REPRODUCE target failure signature during baseline:\n  target: {}\n  actual: {:?} (status={})",
                summary.target_signature, last_attempt.failure_signature, last_attempt.status
            );
            Ok(ExitCode::from(1))
        }
        ShrinkOutcome::CancelledBeforeBaseline { summary } => {
            if let Some(ref sp) = summary_path {
                summary
                    .save(sp)
                    .with_context(|| format!("failed to write shrink summary {}", sp.display()))?;
            }
            eprintln!("Shrink cancelled during baseline before verifying incumbent.");
            Ok(ExitCode::from(2))
        }
        ShrinkOutcome::Minimized { trace, summary } => {
            trace.save(&output_path).with_context(|| {
                format!(
                    "failed to write minimized output trace {}",
                    output_path.display()
                )
            })?;
            if let Some(ref sp) = summary_path {
                summary
                    .save(sp)
                    .with_context(|| format!("failed to write shrink summary {}", sp.display()))?;
            }
            print_shrink_summary(&trace, &summary, &output_path);

            if let Some(ref err) = summary.aborted_by_infrastructure_error {
                eprintln!(
                    "Shrink halted mid-run due to unexpected infrastructure failure [{}]: {} (best verified {}-step trace saved to {})",
                    err.phase,
                    err.error,
                    trace.actions.len(),
                    output_path.display()
                );
                Ok(ExitCode::from(2))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
    }
}

fn print_shrink_summary(trace: &TraceArtifact, summary: &ShrinkSummary, output_path: &Path) {
    println!(
        "Shrink finished: original={} -> baseline={} -> minimized={} step(s), replays={}/{}, offline_rejected={}, duplicates_skipped={}, duration={} ms",
        summary.original_action_count,
        summary.baseline_action_count.unwrap_or(0),
        trace.actions.len(),
        summary.replays_used,
        summary.max_replays,
        summary.candidates_rejected_offline,
        summary.candidates_skipped_duplicate,
        summary.total_duration_ms,
    );
    println!("Saved minimized trace to {}", output_path.display());
    print_replay_summary(trace);
}

fn cmd_step_init(m: &ArgMatches) -> anyhow::Result<bool> {
    let config = extract_model_config(m);
    config.validate().context("invalid ModelConfig")?;

    let offline = m.get_flag("offline");
    if !offline {
        if !m.get_flag("remove-all-instances") {
            bail!(
                "refusing to wipe live Multipass daemon without `--remove-all-instances` (or pass `--offline`)"
            );
        }
        let probe = probe_config(m);
        let (_, mismatches) = reset_daemon_all(&probe, &config)
            .context("failed to wipe and verify initial daemon state")?;
        if !mismatches.is_empty() {
            eprintln!("FAIL: daemon did not match empty initial state s0 after wipe:");
            for mm in &mismatches {
                eprintln!("  - {mm}");
            }
            return Ok(false);
        }
        println!("Live daemon wiped (`multipass delete --all --force`) and verified at empty s0.");
    }

    let path = session_path(m);
    let session = StepSession::new(config);
    session.save(&path)?;
    println!("Initialized model session at {}", path.display());
    Ok(true)
}

fn cmd_step_status(m: &ArgMatches) -> anyhow::Result<bool> {
    let path = session_path(m);
    let session = StepSession::load(&path)
        .with_context(|| format!("failed to load session {}", path.display()))?;
    println!(
        "Session: {} ({} steps executed, {}/{} instances, {}/{} running)",
        path.display(),
        session.history.len(),
        session.state.instance_count(),
        session.config.max_instances,
        session.state.running_count(),
        session.config.max_running_instances,
    );
    println!("{}", serde_json::to_string_pretty(&session.state)?);
    Ok(true)
}

fn cmd_step_schemas(m: &ArgMatches) -> anyhow::Result<bool> {
    let path = session_path(m);
    let session = StepSession::load(&path)
        .with_context(|| format!("failed to load session {}", path.display()))?;
    let schemas = action_schemas(&session.state, &session.config);
    println!(
        "Available schemas from current state: {} total",
        schemas.len()
    );

    let mut preview_rng = m
        .get_one::<u64>("sample-seed")
        .copied()
        .map(StdRng::seed_from_u64);
    let mut alloc = session.name_allocator.clone();
    alloc.register_existing_state(&session.state);

    for (idx, schema) in schemas.iter().enumerate() {
        if let Some(rng) = preview_rng.as_mut() {
            let action = instantiate(schema, &session.state, &session.config, rng, &mut alloc);
            let argv = action.to_cli_args(&session.config.pinned_image).join(" ");
            println!(
                "  [{idx:02}] {:<10} {:<16} -> multipass {argv}",
                schema.scenario_class().to_string(),
                schema.family().to_string(),
            );
        } else {
            println!(
                "  [{idx:02}] {:<10} {schema:?}",
                schema.scenario_class().to_string()
            );
        }
    }
    Ok(true)
}

fn cmd_step_preview(m: &ArgMatches) -> anyhow::Result<bool> {
    let path = session_path(m);
    let session = StepSession::load(&path)
        .with_context(|| format!("failed to load session {}", path.display()))?;
    let raw_action = m.get_one::<String>("action").expect("required");
    let default_spec = session.config.min_valid_spec();
    let action = MultipassAction::parse_flexible(raw_action, &default_spec)
        .map_err(|e| anyhow::anyhow!(e))?;

    let pred = predict(&session.state, &action);
    let argv = action.to_cli_args(&session.config.pinned_image);
    println!("CLI command       : multipass {}", argv.join(" "));
    println!("Predicted outcome : {}", pred.outcome);
    println!(
        "Predicted state   :\n{}",
        serde_json::to_string_pretty(&pred.next_state)?
    );
    Ok(true)
}

fn cmd_step_apply(m: &ArgMatches) -> anyhow::Result<bool> {
    let path = session_path(m);
    let mut session = StepSession::load(&path)
        .with_context(|| format!("failed to load session {}", path.display()))?;
    let raw_actions: Vec<&String> = m.get_many::<String>("action").expect("required").collect();
    let probe = probe_config(m);

    for raw_action in raw_actions {
        let default_spec = session.config.min_valid_spec();
        let action = MultipassAction::parse_flexible(raw_action, &default_spec)
            .map_err(|e| anyhow::anyhow!(e))?;

        let report = execute_and_verify_step(&probe, &mut session, action)
            .context("probe infrastructure failure")?;

        println!("------------------------------------------------------------------------");
        println!("Command           : {}", report.cli_command);
        println!(
            "Outcome           : expected={}, actual={} ({} ms, exit={})",
            report.expected_outcome,
            report.actual_outcome,
            report.receipt.duration_ms,
            report.receipt.exit_code,
        );
        if !report.raw_observation.raw_boot_ids.is_empty() {
            println!(
                "Observed boot_ids : {:?}",
                report.raw_observation.raw_boot_ids
            );
        }
        if !report.stabilization_polls.is_empty() {
            println!(
                "SSH stabilization : {} poll(s) recorded",
                report.stabilization_polls.len()
            );
        }

        if report.passed {
            session.save(&path)?;
            println!(
                "PASS: All observable properties matched model prediction (step #{} committed).",
                session.history.len()
            );
        } else {
            eprintln!("FAIL: Model prediction diverged from live Multipass observation!");
            if !report
                .actual_outcome
                .matches_expected(report.expected_outcome)
            {
                eprintln!(
                    "  * Outcome mismatch: expected {}, got {}",
                    report.expected_outcome, report.actual_outcome
                );
                if !report.receipt.stderr.trim().is_empty() {
                    eprintln!("    stderr: {}", report.receipt.stderr.trim());
                }
            }
            for mm in &report.mismatches {
                eprintln!("  * {mm}");
            }
            return Ok(false);
        }
    }

    Ok(true)
}

fn cmd_step_observe(m: &ArgMatches) -> anyhow::Result<bool> {
    let path = session_path(m);
    let session = StepSession::load(&path)
        .with_context(|| format!("failed to load session {}", path.display()))?;
    let probe = probe_config(m);
    let (raw_obs, polls) = collect_observation(&probe, &session.state, &session.config)
        .context("failed to collect observation")?;
    let mut checker = session.boot_checker.clone();
    let mismatches = compare_observation(&session.state, &session.config, &raw_obs, &mut checker);

    println!("{}", serde_json::to_string_pretty(&raw_obs)?);
    if !polls.is_empty() {
        println!("Stabilization polls: {}", polls.len());
    }
    if mismatches.is_empty() {
        println!("PASS: Live daemon matches current session state.");
        Ok(true)
    } else {
        eprintln!("FAIL: {} mismatch(es) found:", mismatches.len());
        for mm in &mismatches {
            eprintln!("  * {mm}");
        }
        Ok(false)
    }
}
