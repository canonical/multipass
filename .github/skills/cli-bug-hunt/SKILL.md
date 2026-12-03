---
name: cli-bug-hunt
description: 'Long exploratory CLI testing session against Multipass to find and reproduce bugs in a given area, writing simple repro scripts to a memory folder. Takes the Multipass area to test, a memory folder, and optional opt-ins.'
argument-hint: '<area> <memory-folder> [--allow-concurrency] [--allow-state-tampering]'
---

# Multipass CLI bug hunt

## Arguments

This skill takes two positional arguments and optional opt-ins:

1. `<area>`: the particular area of Multipass to explore (e.g. `networking`, `mounts`, `snapshots`, `aliases`). If missing, ask the user.
2. `<memory-folder>`: the folder holding repro scripts of already-found bugs. New bugs are recorded here at the end.
   If it is not given, or you lack permission to read or write it, create a new folder in the current workspace (e.g. `./multipass-bug-hunt/`) and use that instead, telling the user which folder you used.
3. Optional opt-ins (off by default; enable only when passed as flags or explicitly requested by the user):
   - `--allow-concurrency`: allow concurrent execution of `multipass` CLI commands (e.g. overlapping `launch`, `delete`, or other commands with `&` and `wait`).
   - `--allow-state-tampering`: allow controlled fault injection on Multipass's internal files, data directories, or daemon state (e.g. deleting or corrupting a state JSON file and restarting the daemon) to test how the CLI handles bad or missing internal state.

## Task

The environment has Multipass installed and possibly the matching codebase. Run a long CLI testing session exploring and breaking edge cases in `<area>`. Do not just do the ordinary: look for unusual inputs, odd command sequences, boundary values, repeated/partial/interrupted operations, bad state transitions, and so on.

The goal is to find ways of breaking Multipass **through the CLI**.

## Plan first

Before running any test, read `<memory-folder>` (see below) and write a plan: the sub-areas, commands and edge-case ideas you will explore, ordered by how likely they are to break things and excluding already-found bugs. Keep it as a checklist, follow it during the session, and update it as you learn.

## Rules

- **Read `<memory-folder>` first.** Scripts there are bugs already found. Do not explore or report them again.
- Only use `multipass` commands, plus auxiliary tools for diagnostics, verification, or root-cause analysis (shell utilities, `ip`, service tools, etc.). Do not tamper directly with Multipass's internal files, data directories, or daemon state unless `--allow-state-tampering` is enabled; when it is, limit changes to Multipass's own data/config files and daemon lifecycle, and always back up and restore the original state afterward.
- If the codebase is available, use it only as a guide to find suspicious spots, never as the source of truth. Real CLI behavior decides what is a bug.
- Do not run `multipass` CLI commands concurrently (via `&` or parallel tool calls) — especially non-read-only commands such as `launch` or `delete`, which are inherently riskier — as concurrent CLI execution is not currently supported. Only test concurrent CLI execution when `--allow-concurrency` is enabled (or `<area>` explicitly asks for it), keeping runs bounded and synchronized with `wait`.
- **Reproduce before reporting.** A bug is only included once you have confirmed it by reproducing it. Discard anything you cannot reproduce.
- Clean up instances, aliases, settings, and any other resources or state changes you create during exploration and when done.

## Reproduction scripts

For every confirmed bug, write a script that runs the same commands and reproduces the issue. Put it in `<memory-folder>` (or the fallback workspace folder) at the end of the session.

- Simple commands only (`multipass launch`, `multipass exec`, ..., plus `&`/`wait` or controlled file/daemon steps when opted in). **Do not use variables**, loops or helper functions; hard-code names and values.
- Add a small explanation as comments at the top: what the bug is, expected behavior, and actual behavior.
- One script per bug, with a descriptive file name.
- Make each script establish a clean starting state for any hard-coded resources, settings, or files it touches and clean up what it creates or modifies at the end (e.g. `multipass delete --purge ...`, `multipass unalias ...`, resetting `multipass set` keys, restoring backed-up files) so reruns neither fail on leftovers nor leak resources. If the bug itself prevents in-script cleanup, document the exact reset/cleanup commands in the top comments.
- Reset any leftover state from exploratory testing before running each script once more to verify it reproduces the issue from a clean starting state, and perform any documented manual cleanup afterward.

Example:

```sh
#!/bin/sh
# Bug: `multipass set` accepts an empty value for local.driver and breaks later calls.
# Expected: an error is returned. Actual: the command succeeds and `multipass get` then fails.
multipass set local.driver=qemu
multipass set local.driver=
multipass get local.driver
multipass set local.driver=qemu
```

## Final report

Briefly list each confirmed bug with its script path and the output from its verification run, plus areas explored that turned up nothing.
