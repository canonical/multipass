# `multipass stop --force` sends `SIGKILL` directly to QEMU, corrupting QCOW2 disk images (`BLOCK_IO_ERROR`)

## Summary

On the Linux QEMU backend, `multipass stop --force` (`ShutdownPolicy::Poweroff`) immediately sends `SIGKILL` (`vm_process->kill()`) to the `qemu-system-*` host process instead of issuing QMP `quit` first.

Killing QEMU with `SIGKILL` while the guest is performing disk writes interrupts QEMU in the middle of QCOW2 metadata updates (L2 tables / refcount blocks), corrupting the host QCOW2 image container. On the next `multipass start`, QEMU detects the QCOW2 metadata corruption and emits `QMP: BLOCK_IO_ERROR` (`"reason": "Input/output error"`, `"operation": "write"`, `"nospace": false`) on guest writes. Depending on which writes fail, the VM either runs with I/O errors / a read-only root filesystem or fails to bring up SSH altogether, causing `multipass start` to hang for 5 minutes and transition the instance to `Unknown`.

## Environment

- Multipass client and daemon: `1.18.0-dev.1236+g05bce594`
- Host: Linux x86-64, QEMU `10.0.3` backend with KVM
- Ubuntu image: Noble (`24.04 LTS`)

## Steps to reproduce

Start `multipassd` with debug logging (`--logger stderr -V debug`), then run:

```bash
MP=./build/bin/multipass
$MP launch --name repro-qcow2-corrupt --cpus 2 --memory 1024M --disk 6G noble

for i in 1 2 3 4 5 6 7 8; do
  echo "=== iter $i ==="
  $MP exec repro-qcow2-corrupt -- sh -c 'dd if=/dev/urandom of=/var/tmp/blob bs=1M count=80 conv=notrunc 2>/dev/null &' || true
  sleep 0.3
  $MP stop --force repro-qcow2-corrupt
  $MP start repro-qcow2-corrupt
done
```

**Expected:** `multipass stop --force` powers off the guest immediately without corrupting the host QCOW2 container, and subsequent `multipass start` boots cleanly with zero `BLOCK_IO_ERROR` events.

**Actual:** Within 2 iterations, `multipassd` logs repeated QMP `BLOCK_IO_ERROR` events on `hda` upon `start`:

```text
[debug] [repro-qcow2-corrupt] QMP: {"timestamp": {"seconds": 1796547738, "microseconds": 613406}, "event": "BLOCK_IO_ERROR", "data": {"device": "hda", "nospace": false, "node-name": "#block356", "qom-path": "/machine/peripheral-anon/device[0]", "reason": "Input/output error", "operation": "write", "action": "report"}}
```

In the original PBT failure (`seed=8701564981528039872`, step #658 on `pbt-c4ltu8pj-clone1-clone2`), the same `BLOCK_IO_ERROR` prevented the guest from completing boot, causing `multipass start` to time out after 300 s (exit code 75) and leave the instance in `Unknown`.

## Root cause

In [`QemuVirtualMachine::shutdown()`](../src/platform/backends/qemu/qemu_virtual_machine.cpp#L343-L359):

```cpp
if (shutdown_policy == ShutdownPolicy::Poweroff)
{
    mpl::info(vm_name, "Forcing shutdown");

    if (vm_process)
    {
        mpl::info(vm_name, "Killing process");
        force_shutdown = true;
        lock.unlock();
        vm_process->kill();
        if (vm_process != nullptr && !vm_process->wait_for_finished(kill_process_timeout))
        {
            ...
        }
    }
```

`vm_process->kill()` delivers `SIGKILL` immediately, giving QEMU no opportunity to flush and close its QCOW2 block driver state. By contrast, QMP `{"execute": "quit"}` immediately powers off the guest (equivalent to pulling the virtual power cord — no guest ACPI wait) while allowing QEMU to cleanly close its QCOW2 image file and metadata before exiting.

(Note: [`QemuVirtualMachine`](../src/platform/backends/qemu/qemu_virtual_machine.cpp#L551) also calls `vm_process->kill()` after `savevm suspend` completes, rather than QMP `quit`.)

## Suggested fix

1. In `QemuVirtualMachine::shutdown(ShutdownPolicy::Poweroff)`, send QMP `{"execute": "quit"}` first and wait up to `kill_process_timeout` for QEMU to exit cleanly; fall back to `vm_process->kill()` (`SIGKILL`) only if QEMU does not exit within the timeout (or if `vm_process` is not running/responsive on QMP).
2. Consider also handling `QMP: BLOCK_IO_ERROR` events in `QemuVirtualMachine` (at least logging them at `error` level rather than `debug` only).

## PBT trace

- Trace artifact: [`traces/qemu-force-stop-sigkill-corrupts-qcow2.trace.json`](traces/qemu-force-stop-sigkill-corrupts-qcow2.trace.json)
- Seed: `8701564981528039872`, failing step `#658` (`multipass start pbt-c4ltu8pj-clone1-clone2 pbt-fcbzamz3`)
- Signature: `ModelDivergence(cmd=Start, expected=Success, actual=UnclassifiedExit(75), mismatches={LifecycleState, Ipv4Liveness, InfoRuntimeField, BootIdentity(MissingOrEmpty)})`
