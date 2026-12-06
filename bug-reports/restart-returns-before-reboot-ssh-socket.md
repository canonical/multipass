# `multipass restart` can return success before the guest reboots on Noble (`ssh.socket` activation race)

## Summary

On Ubuntu 24.04 (Noble), OpenSSH is socket-activated via `ssh.socket`. During `multipass restart`, the daemon runs `sudo systemctl stop ssh` before `sudo reboot` so that `wait_until_ssh_up()` will not reconnect until the guest finishes rebooting. However, stopping `ssh.service` alone leaves `ssh.socket` active and listening on port 22.

When `wait_until_ssh_up()` probes port 22 before `sudo reboot` tears down `ssh.socket`, systemd socket-activates `ssh.service` back up on the **old boot**. `multipass restart` returns exit code 0 in ~200 ms while the guest is still shutting down, and subsequent commands (`multipass exec`, `multipass shell`, etc.) immediately fail or hang as the VM resets seconds later.

## Environment

- Multipass client and daemon: `1.18.0-dev.1236+g05bce594`
- Host: Linux x86-64, QEMU backend with KVM
- Ubuntu image: Noble (`24.04 LTS`), `ssh.socket` active

## Steps to reproduce

Run a short restart loop on a Noble instance:

```bash
MP=./build/bin/multipass
$MP launch --name repro-restart-race --cpus 2 --memory 768M noble
$MP exec repro-restart-race -- systemctl is-active ssh.socket

for i in 1 2 3 4 5; do
  b1=$($MP exec repro-restart-race -- cat /proc/sys/kernel/random/boot_id)
  t0=$(date +%s%3N)
  $MP restart repro-restart-race
  t1=$(date +%s%3N)
  dt=$((t1 - t0))
  b2=$(timeout 5 $MP exec repro-restart-race -- cat /proc/sys/kernel/random/boot_id 2>&1 || echo TIMEOUT)
  echo "iter=$i dt=${dt}ms before=$b1 after=$b2"
done
```

**Expected:** Every `multipass restart` waits for the guest to reboot and come back up (~8–11 s), and the immediate `multipass exec` succeeds with a new `boot_id`.

**Actual:** Within a few iterations, `multipass restart` returns in ~200 ms and the immediate `exec` fails or times out as the guest resets:

```text
active
iter=1 dt=8392ms before=09083456-8fed-4004-9e8b-8bf952b8fc6e after=7e9d75b9-8cc5-4c40-a226-f41c6c2a8b40
iter=2 dt=11469ms before=7e9d75b9-8cc5-4c40-a226-f41c6c2a8b40 after=6e098172-78fa-4c34-9e93-3e53157ecf16
iter=3 dt=218ms before=6e098172-78fa-4c34-9e93-3e53157ecf16 after=exec failed: ssh connection failed: 'Socket error: Connection reset by peer'
```

## Root cause and evidence

In [`src/daemon/daemon.cpp`](../src/daemon/daemon.cpp#L114) and [`ssh_reboot()`](../src/daemon/daemon.cpp#L1018-L1028):

```cpp
constexpr auto stop_ssh_cmd = "sudo systemctl stop ssh";
```

```cpp
grpc::Status ssh_reboot(mp::VirtualMachine& vm)
{
    // This allows us to later detect when the machine has finished restarting by waiting for SSH to
    // be back up. Otherwise, there would be a race condition, and we would be unable to distinguish
    // whether it had ever been down.
    stop_accepting_ssh_connections(vm);
    ...
    vm.ssh_exec(reboot_cmd);
```

Daemon debug logs from the failing trace (`seed=104`) show the race directly:

```text
[07:54:15.408] [debug] [daemon] Rebooting pbt-7c5pj3ho
[07:54:15.408] [debug] [ssh session] Executing 'sudo systemctl stop ssh'
[07:54:15.431] [debug] [ssh session] Executing 'sudo reboot'
[07:54:15.447] [debug] [pbt-7c5pj3ho] Dropping cached SSH session
[07:54:15.447] [debug] [pbt-7c5pj3ho] Waiting for SSH to be up
[07:54:15.579] [debug] [pbt-7c5pj3ho] Caching initial SSH session   <-- reconnected 132 ms later on old boot!
...
[07:54:18.778] [debug] [pbt-7c5pj3ho] QMP: {"event": "RESET", "data": {"guest": true, "reason": "guest-reset"}}
[07:54:18.778] [info] [pbt-7c5pj3ho] VM restarting
[07:54:18.778] [info] [pbt-7c5pj3ho] State changed from running to restarting
```

Note also that [`ssh_reboot()`](../src/daemon/daemon.cpp#L1023) ignores the `grpc::Status` returned by `stop_accepting_ssh_connections(vm)`.

## Suggested fix

Stop both `ssh.socket` and `ssh.service` before invoking `sudo reboot` (while remaining compatible with older Ubuntu releases that do not have `ssh.socket`), for example:

```cpp
constexpr auto stop_ssh_cmd = "sudo systemctl stop ssh.socket ssh 2>/dev/null || sudo systemctl stop ssh";
```

Additionally, recording `/proc/sys/kernel/random/boot_id` before reboot (or waiting for a changed `boot_id` / QMP `RESET` event) would eliminate the race even on non-systemd guests.

## PBT trace

- Trace artifact: [`traces/restart-returns-before-reboot-ssh-socket.trace.json`](traces/restart-returns-before-reboot-ssh-socket.trace.json)
- Seed: `104`, failing step `#07` (`multipass restart pbt-7c5pj3ho`)
- Signature: `AdapterInfrastructure(StepObservation, TimedOut)` (boot ID `exec` timed out after `restart` returned in 185 ms)
