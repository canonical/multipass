# HCS `suspend` fails when a target is already suspended

## Summary

On Windows with the `hcs` driver, suspending an already-suspended instance
returns exit code 2 and HCS error `0x80370110` (“The virtual machine or
container with the specified identifier is not running”). In a multi-instance
command, other targets may already have been suspended by the time the command
reports failure.

## Environment

- Windows 11 Pro x64, build 26200; HCS backend; Ubuntu 24.04 LTS (`noble`).
- Baseline client and daemon: `1.18.0-dev.1238+g6d634a80.win`.
- Live PBT campaign: seed `61206`, 2,000 planned actions per case, maximum
  10 instances and 5 running at once. The first case failed at zero-based step
  `#07`, after seven verified actions.

The failing batch targeted `pbt-25fqyrng` (running after `snapshot --restart`)
and `pbt-9wt66ith` (already suspended). The command returned exit code 2 even
though the subsequent observations showed that both instances were suspended.
The PBT signature was `ModelDivergence(cmd=Suspend, expected=Success,
actual=UnclassifiedExit(2), mismatches={})`.

## Reproduce

On a test daemon using HCS:

```powershell
$mp = ".\build\bin\multipass.exe"
& $mp launch noble --name repro-hcs-suspend --cpus 1 --memory 1792M --disk 6400M
& $mp suspend repro-hcs-suspend
& $mp suspend repro-hcs-suspend
& $mp list
& $mp delete repro-hcs-suspend --force
```

**Expected:** Both suspend commands succeed, and the instance remains
`Suspended` after the second command.

**Actual on the baseline:** The second command fails with `Could not pause VM
for suspend: 0x80370110`, while the instance remains `Suspended`.

## Root cause and fix

[`HCSVirtualMachine::suspend()`](../src/platform/backends/hcs/hcs_virtual_machine.cpp)
called the HCS pause operation unconditionally. An HCS suspend saves the VM
state and terminates the active compute system, so the next suspend tries to
pause a system that is no longer running.

Make the operation a successful no-op unless the cached state is `running`
or `delayed_shutdown`. The daemon refreshes the backend state before dispatching
the request. This preserves existing saved state, keeps running instances
eligible for suspend, and matches the behavior of the QEMU and PowerShell
Hyper-V backends.

## PBT trace

The [three-step trace](traces/hcs-suspend-already-suspended.trace.json)
reproduced the same failure signature against the baseline daemon. To replay
it, point `MULTIPASS_SERVER_ADDRESS` at a disposable HCS daemon. PBT deletes
all instances managed by that daemon when it resets the test.

```powershell
$pbt = ".\tools\pbt\target\release\multipass-pbt.exe"
& $pbt replay .\bug-reports\traces\hcs-suspend-already-suspended.trace.json `
    --adapter cli --multipass-bin $mp --remove-all-instances --expect-same-failure
```

Omit `--expect-same-failure` when verifying the fix; all three steps should pass.

## Verification

The rebuilt Windows daemon passed all three steps of the minimal trace and
all eight steps of the original campaign through the previously failing batch.
In the batch replay, both targets ended suspended and the command returned
exit code 0. The HCS VM unit suite passed, including the repeat-suspend
and stopped-VM tests.
