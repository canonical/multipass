# QEMU VM stays stuck in `Running` after `suspend → stop --force → start → suspend` (`update_shutdown_status` not reset)

## Summary

On the Linux QEMU backend, `QemuVirtualMachine::suspend()` sets `update_shutdown_status = false`, and `QemuVirtualMachine::start()` only resets `update_shutdown_status = true` when resuming from `State::suspended`.

If a suspended instance is force-stopped (`multipass stop --force`, which deletes the suspend snapshot and transitions the instance to `State::stopped`) and then started again (`multipass start` or `multipass restart`), `update_shutdown_status` remains `false` for the rest of the VM's lifetime. As a result:

1. A subsequent `multipass suspend` skips `set_state(State::suspending)`, saves the QEMU `suspend` snapshot, and kills QEMU, while `on_suspend()` skips `set_state(State::suspended)` because the state is still `Running`. The CLI exits with code 0 (printing `Process crashed`), QEMU is dead, a `suspend` snapshot exists on disk, and Multipass permanently reports the instance as `Running`.
2. Any subsequent `multipass info <vm>` fails with `info failed: ssh connection failed: 'No route to host'` because Multipass attempts to SSH into a VM whose QEMU process no longer exists.
3. Subsequent graceful shutdowns (`multipass stop` or guest `poweroff`) and QEMU crashes also skip `on_shutdown()` / `on_error()` because those handlers are gated on `update_shutdown_status`.

## Environment

- Multipass client and daemon: `1.18.0-dev.1236+g05bce594`
- Host: Linux x86-64, QEMU backend with KVM
- Ubuntu image: Noble (`24.04 LTS`)

## Steps to reproduce

```bash
MP=./build/bin/multipass

$MP launch --name repro-stuck-running --cpus 1 --memory 768M noble
$MP suspend repro-stuck-running
$MP stop --force repro-stuck-running
$MP start repro-stuck-running
$MP suspend repro-stuck-running

$MP list
$MP info repro-stuck-running
```

**Expected:** After the second `multipass suspend`, `multipass list` reports `repro-stuck-running` as `Suspended`, and `multipass info repro-stuck-running` succeeds and reports `State: Suspended`.

**Actual:** The second `multipass suspend` prints `error: program: .../qemu-system-x86_64; error: Process crashed` and exits 0. Afterwards:

```text
Name                    State             IPv4             Image               Mounts  Zone
repro-stuck-running     Running           10.97.0.86       Ubuntu 24.04 LTS    0       zone1
```

and `multipass info repro-stuck-running` fails with exit code 2:

```text
info failed: ssh connection failed: 'No route to host'
```

Daemon logs during cleanup also confirm the inconsistent state:

```text
[warning] [repro-stuck-running] Image has a suspension snapshot, but the state is running
```

## Root cause

In [`src/platform/backends/qemu/qemu_virtual_machine.cpp`](../src/platform/backends/qemu/qemu_virtual_machine.cpp#L406-L423):

```cpp
void mp::QemuVirtualMachine::suspend()
{
    const auto state = cached_state();
    if ((state == State::running || state == State::delayed_shutdown) && vm_process->running())
    {
        if (update_shutdown_status)
        {
            set_state(State::suspending);
            update_shutdown_status = false;
        }
```

And in [`QemuVirtualMachine::start()`](../src/platform/backends/qemu/qemu_virtual_machine.cpp#L274-L285):

```cpp
void mp::QemuVirtualMachine::start()
{
    initialize_vm_process();

    if (fetch_state() == State::suspended)
    {
        mpl::info(vm_name, "Resuming from a suspended state");

        update_shutdown_status = true;
        is_starting_from_suspend = true;
        network_deadline = std::chrono::steady_clock::now() + 5s;
    }
```

Because `QemuVirtualMachine::shutdown(ShutdownPolicy::Poweroff)` transitions a `suspended` VM to `stopped` without resetting `update_shutdown_status`, the next `start()` takes the `else` branch and never restores `update_shutdown_status = true`. All subsequent `suspend()`, `error_occurred` (line 581), and `finished` (line 622) handlers then behave as if the VM were being suspended during daemon destruction.

## Suggested fix

Always reset `update_shutdown_status = true;` unconditionally in `QemuVirtualMachine::start()` (before the `if (fetch_state() == State::suspended)` branch) and in `QemuVirtualMachine::shutdown(ShutdownPolicy::Poweroff)`.

## PBT trace

- Trace artifact: [`traces/qemu-suspend-force-stop-leaves-vm-stuck-running.trace.json`](traces/qemu-suspend-force-stop-leaves-vm-stuck-running.trace.json)
- Seed: `5079718271975904807`, failing step `#55` (`multipass suspend --all`)
- Signature: `AdapterInfrastructure(StepObservation, ObservationCommandFailed)` (`info failed: ssh connection failed: 'No route to host'` on `pbt-6pmg9jab`)
