# Immediate force-stop after launching Noble can leave SSH unusable on restart

## Summary

On the Linux QEMU backend, `multipass launch` can return successfully before the guest's newly generated SSH host keys are durable on disk. If `multipass stop --force` immediately follows launch, QEMU is killed and the key files can survive as zero-byte files. Cloud-init's per-instance marker for SSH setup survives, so cloud-init skips key generation on the next boot. OpenSSH cannot start, and `multipass restart` waits for SSH until its default five-minute readiness timeout.

The guest boots, gets a DHCP lease, and responds to ping. The timeout occurs while waiting for SSH readiness.

## Environment

- Multipass client and daemon: `1.18.0-dev.1236+g05bce594`
- Host: Linux x86-64, QEMU backend with KVM
- Ubuntu image: Noble (`24.04 LTS`), build `20261017`
- Image SHA-256: `04e8f2461a16a44e78a370284471f29616cdd9baf1893df25807b71f985b6c94`
- Guest packages: cloud-init `26.1-0ubuntu1~24.04.1`, OpenSSH server `1:9.6p1-3ubuntu13.20`

## Steps to reproduce

From the Multipass `build/` directory, with the development daemon running, run these commands on a **fresh, disposable instance**. Keep the commands chained: the delay between launch and force-stop matters. The `noble` alias can move to a newer build; use `./bin/multipass images noble --format json` to check the image version.

```bash
vm=noble-force-stop-repro

./bin/multipass launch --name "$vm" --cpus 1 --memory 1536M --disk 10112M noble &&
    ./bin/multipass stop --force "$vm" &&
    ./bin/multipass restart -vvvv "$vm"
```

For a shorter diagnostic run, prefix the final command with `timeout 60`. This bounds the client wait; it does not stop the VM. While restart is waiting, run `./bin/multipass list` in another terminal to see the instance in `Starting`.

**Expected:** The freshly launched guest boots again, SSH becomes available, and `restart` returns successfully.

**Actual:** QEMU starts and the guest gets a DHCP lease and responds to ping, but connections to port 22 repeatedly return `Connection refused`. Multipass keeps the instance in `Starting` until its SSH readiness timeout. Rebooting the affected guest again does not regenerate the keys.

The failure reproduced on two fresh Multipass instances when the force-stop immediately followed launch. Force-stopping after a delay succeeded. Both of the following controls also succeeded on fresh instances:

- Use `./bin/multipass stop "$vm"` without `--force`, then restart.
- Run `./bin/multipass exec "$vm" -- sync` before `stop --force`, then restart.

## Root cause and evidence

The same failure reproduced in standalone QEMU with the exact Noble image and a serial console. Killing QEMU as soon as `/var/lib/cloud/instance/boot-finished` became visible reproduced the SSH failure and allowed inspection of the guest disk and journal independently of Multipass.

1. **Launch checks that cloud-init's marker is visible.** [`BaseVirtualMachine::wait_for_cloud_init()`](../src/platform/backends/shared/base_virtual_machine.cpp#L426) checks for `/var/lib/cloud/instance/boot-finished` over SSH. The marker can be visible to the guest while earlier writes are still pending.
2. **Force-stop kills QEMU immediately.** [`QemuVirtualMachine::shutdown(Poweroff)`](../src/platform/backends/qemu/qemu_virtual_machine.cpp#L343) kills the QEMU process without shutting down the guest. After a second boot, all six RSA, ECDSA, and Ed25519 host key files existed but were zero bytes. The `sem/config_ssh` marker also existed. Cloud-init checks for that marker's existence, so it skipped SSH setup even though the keys were unusable.
3. **OpenSSH fails and systemd closes the listening socket.** The guest journal recorded `sshd: no hostkeys available -- exiting` and then `ssh.socket: Failed with result 'service-start-limit-hit'`. Port 22 refused connections while the rest of the guest was online. Multipass [waits for SSH as part of restart readiness](../src/daemon/daemon.cpp#L4224).

Representative excerpts from the reproduced guest:

```text
0 bytes  /etc/ssh/ssh_host_rsa_key
0 bytes  /etc/ssh/ssh_host_rsa_key.pub
0 bytes  /etc/ssh/ssh_host_ecdsa_key
0 bytes  /etc/ssh/ssh_host_ecdsa_key.pub
0 bytes  /etc/ssh/ssh_host_ed25519_key
0 bytes  /etc/ssh/ssh_host_ed25519_key.pub

cloud-init: config-ssh already ran (freq=once-per-instance)
sshd: no hostkeys available -- exiting.
systemd: ssh.socket: Failed with result 'service-start-limit-hit'.
```

Through the serial console, I removed only the empty host key files, regenerated the missing keys with `ssh-keygen -A`, reset the failed systemd units, and started `ssh.socket`. SSH worked again without another reboot.

## Potential fixes

| Option | What it addresses | Trade-off |
| --- | --- | --- |
| **Make cloud-init's SSH setup crash-safe** | Ensure the generated host keys and their directory entries are durable before recording successful SSH setup. The existing semaphore is created before the module runs and should not serve as proof of durable completion. | Addresses the underlying failure across hypervisors. Needs an upstream change and a regression test that interrupts provisioning and boots the same disk again. |
| **Validate host keys on boot and repair an incomplete setup** | If cloud-init recorded SSH setup but the keys it was responsible for are missing or empty, recover before `sshd` starts. Preserve valid keys and explicitly supplied host identities. | Can also recover already affected guests. Requires distinguishing incomplete provisioning from intentional SSH configuration. |
| **Flush guest writes before Multipass reports launch success** | On supported guests, run `sync` after cloud-init completion and before returning success. The manual `sync` control prevented the failure in this reproduction. | Adds launch latency and needs a compatibility and error-handling policy for custom images. Does not repair affected guests or protect writes made after launch returns. |

The upstream fix should make SSH provisioning recoverable after an abrupt poweroff. A launch-time flush is a separate mitigation to evaluate. `stop --force` must still work when the guest cannot respond. In the meantime, use a graceful `multipass stop` immediately after launch when the guest is responsive.

## PBT traces

- Via `launch → suspend → stop --force → restart`: [`traces/noble-force-stop-ssh-restart-timeout-via-suspend.trace.json`](traces/noble-force-stop-ssh-restart-timeout-via-suspend.trace.json) (`seed=4609069379142427840`, failing step `#60`)
- Via `clone → snapshot --restart → stop --force → start` (where `start` returns while `cloud-init` is still `running`): [`traces/noble-force-stop-ssh-restart-timeout-via-clone.trace.json`](traces/noble-force-stop-ssh-restart-timeout-via-clone.trace.json) (`seed=14056145320758602004`, failing step `#309`)
