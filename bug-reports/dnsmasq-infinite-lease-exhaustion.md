# `dnsmasq` infinite DHCP leases permanently exhaust the `/24` pool when `dhcp_release` fails or is missing

## Summary

On the Linux QEMU backend, `multipassd` starts `dnsmasq` with `infinite` DHCP leases over a 253-address `/24` range (`--dhcp-range 10.97.0.2,10.97.0.254,infinite`) and relies exclusively on invoking an external `dhcp_release` binary during `DNSMasqServer::release_mac()` to reclaim IP addresses when instances are deleted.

If `dhcp_release` fails (for example, when `dnsmasq-utils` is not installed on a source-built Linux host, or if a release call fails / daemon crashes before release), `multipassd` only logs a warning and never prunes stale entries from `dnsmasq.leases`. After 253 instances have been launched and deleted over the lifetime of the lease file, the entire `/24` pool is permanently exhausted. Every subsequent `multipass launch` then boots QEMU, never receives a DHCP lease, hangs for the full 5-minute SSH readiness timeout (exit code 75), and leaves the new instance in `Unknown` — even when `multipass list` shows zero instances.

## Environment

- Multipass client and daemon: `1.18.0-dev.1236+g05bce594`
- Host: Linux x86-64, QEMU backend (`dnsmasq-base` installed, `dhcp_release` / `dnsmasq-utils` absent)
- Lease file: `/root/.local/share/multipassd/network/dnsmasq.leases`

## Steps to reproduce

1. On a Linux host where `dhcp_release` is missing (or fails), start `multipassd` and repeatedly launch and delete instances (253 times across one or more daemon lifetimes, e.g., via `multipass-pbt run`).
2. Once all 253 addresses in `10.97.0.2–10.97.0.254` have been leased, delete all instances (`multipass delete --all --force`) so `multipass list` reports `No instances found.`.
3. Launch one more instance:
   ```bash
   ./build/bin/multipass launch --name repro-no-ip noble
   ```

**Expected:** Either `multipassd` fails fast at startup when `dhcp_release` is unavailable, or it prunes leases belonging to non-existent instances / uses non-infinite leases so new instances can always acquire an IP.

**Actual:** `multipass launch` hangs for 300 seconds and fails with exit code 75, leaving `repro-no-ip` in `Unknown` with no IPv4 address. Daemon logs show:

```text
[warning] [dnsmasq] failed to release ip addr 10.97.0.254 with mac 52:54:00:24:8b:ee: FailedToStart
[warning] [dnsmasq] failed to release ip addr 10.97.0.3 with mac 52:54:00:02:59:9f: FailedToStart
[warning] [dnsmasq] failed to release ip addr 10.97.0.5 with mac 52:54:00:60:15:22: FailedToStart
...
[info] [pbt-vjzaoxj5] State changed from starting to unknown
...
[warning] [dnsmasq] attempting to release non-existent addr: 52:54:00:0d:c1:d0
```

## Root cause

1. [`make_dnsmasq_subnet_args()`](../src/platform/backends/qemu/linux/dnsmasq_process_spec.cpp#L41-L43) configures `infinite` DHCP leases on a `/24` subnet (253 usable host addresses):
   ```cpp
   << "--dhcp-range"
   << QString("%1,%2,infinite")
          .arg(QString::fromStdString(start_ip.as_string()))
          .arg(QString::fromStdString(end_ip.as_string()));
   ```
2. [`DNSMasqServer::release_mac()`](../src/platform/backends/qemu/linux/dnsmasq_server.cpp#L143-L184) invokes `dhcp_release` via `QProcess` and only logs a warning on `FailedToStart` or non-zero exit code.
3. Neither `DNSMasqServer` nor `QemuPlatform` checks for `dhcp_release` at startup, nor do they reconcile/prune `dnsmasq.leases` against active instances when starting `dnsmasq` or when `dhcp_release` fails.
4. **Documentation gap:** In [`BUILD.linux.md`](../BUILD.linux.md#L82-L99), `dnsmasq-utils` (which provides `dhcp_release`) is listed inside a single flat `apt install` command alongside many packages that are not actually required in all setups (e.g., `xterm`, `libatm1`, `libgl1`), with no explanation of which runtime tools `multipassd` requires or why `dnsmasq-utils` is needed. Developers running source-built `multipassd` can easily skip that block and never notice the silent `FailedToStart` warnings until the `/24` pool runs out.

## Suggested fix

1. **Prune stale leases / avoid permanent exhaustion:** Reconcile `dnsmasq.leases` against existing instance MAC addresses before starting `dnsmasq` (or when `dhcp_release` fails), and consider using a finite DHCP lease time instead of `infinite` leases on a `/24` subnet.
2. **Clearer runtime diagnostics:** Check for `dhcp_release` availability when `DNSMasqServer` starts and emit a prominent, actionable warning (or error) explaining that `dhcp_release` (`dnsmasq-utils`) is missing and that deleted instances will leak DHCP leases until the subnet is exhausted.
3. **Bundle `dhcp_release`:** Consider bundling `dhcp_release` alongside `dnsmasq` in Multipass builds/packages so `multipassd` does not depend on it being installed separately on the host.
4. **Improve [`BUILD.linux.md`](../BUILD.linux.md#L80-L99):** Document which runtime dependencies are strictly required by `multipassd` (and what each is used for, such as `dnsmasq-utils` for releasing DHCP leases on instance deletion) rather than grouping them with optional or unused packages.

## PBT trace

- Trace artifact: [`traces/dnsmasq-infinite-lease-exhaustion.trace.json`](traces/dnsmasq-infinite-lease-exhaustion.trace.json)
- Seed: `13834009247474731199`, failing step `#139` (`multipass launch --name pbt-vjzaoxj5 --cpus 4 --memory 1024M --disk 9344M noble`)
- Signature: `ModelDivergence(cmd=Launch, expected=Success, actual=UnclassifiedExit(75), mismatches={LifecycleState, Ipv4Liveness, InfoRuntimeField, BootIdentity(MissingOrEmpty)})`
