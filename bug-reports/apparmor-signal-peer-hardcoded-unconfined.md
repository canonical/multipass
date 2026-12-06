# Non-snap `multipassd` cannot kill QEMU or dnsmasq when started under a non-`unconfined` AppArmor label

## Summary

When `multipassd` runs outside a snap (`SNAP` not set), the generated AppArmor profiles for `qemu-system-*` and `dnsmasq` hardcode `signal (receive) peer=unconfined,`. If `multipassd` is launched from any process carrying an AppArmor label other than `unconfined` (for example, a classic snap terminal/editor such as `snap.alacritty.alacritty (complain)` or a confined systemd unit), AppArmor denies `SIGKILL` / `SIGTERM` from `multipassd` to its own child processes.

As a result, `multipass delete --force` and `multipass stop --force` fail with:

```text
delete failed: The QEMU process did not finish within 5000 milliseconds after being killed
```

and the QEMU process keeps running.

## Environment

- Multipass client and daemon: `1.18.0-dev.1236+g05bce594`
- Host: Linux x86-64, QEMU backend with KVM, AppArmor enabled
- Caller AppArmor label (`/proc/self/attr/apparmor/current`): `snap.alacritty.alacritty (complain)`

## Steps to reproduce

1. From a shell running under a non-`unconfined` AppArmor label (verify with `cat /proc/self/attr/apparmor/current`, e.g., inside the `alacritty` classic snap), start the source-built daemon:
   ```bash
   sudo ./build/bin/multipassd --logger stderr -V debug
   ```
2. Launch an instance and immediately force-delete (or force-stop) it:
   ```bash
   ./build/bin/multipass launch --name repro-aa-kill noble
   ./build/bin/multipass delete --force repro-aa-kill
   ```

**Expected:** `multipassd` kills the QEMU process and deletes `repro-aa-kill`.

**Actual:** `multipass delete --force repro-aa-kill` exits with code 2 after 5 seconds:

```text
delete failed: The QEMU process did not finish within 5000 milliseconds after being killed
```

`multipass list` still shows `repro-aa-kill` as `Running`, and the kernel audit log records:

```text
apparmor="DENIED" operation="signal" class="signal" profile="multipass.repro-aa-kill.qemu-system-x86_64" pid=413892 comm="multipassd" requested_mask="receive" denied_mask="receive" signal=kill peer="snap.alacritty.alacritty"
```

## Root cause

In both [`QemuVMProcessSpec::apparmor_profile()`](../src/platform/backends/qemu/qemu_vm_process_spec.cpp#L243-L251) and [`DnsmasqProcessSpec::apparmor_profile()`](../src/platform/backends/qemu/linux/dnsmasq_process_spec.cpp#L132-L141), the non-snap fallback hardcodes `signal_peer = "unconfined"`:

```cpp
try
{
    root_dir = mpu::snap_dir();
    signal_peer = "snap.multipass.multipassd";
}
catch (const mp::SnapEnvironmentException&)
{
    signal_peer = "unconfined";
}
```

Because `multipassd` inherits its parent's AppArmor confinement label (e.g., `snap.alacritty.alacritty`), the kernel rejects signals sent by `multipassd` to the enforced `multipass.<vm>.qemu-system-x86_64` and `multipass.dnsmasq` profiles.

## Suggested fix

In the non-snap branch, query `multipassd`'s own current AppArmor label (via `aa_getcon()` from `<sys/apparmor.h>` or by reading `/proc/self/attr/apparmor/current` and stripping the trailing ` (mode)` suffix), falling back to `"unconfined"` only if the label cannot be read or is empty.

## PBT trace

- Trace artifact: [`traces/apparmor-signal-peer-hardcoded-unconfined.trace.json`](traces/apparmor-signal-peer-hardcoded-unconfined.trace.json)
- Seed: `104`, failing step `#04` (`multipass delete --force --all`)
- Signature: `ModelDivergence(cmd=DeleteInstance, expected=Success, actual=UnclassifiedExit(2), mismatches={UnexpectedInstance, DeletedInstanceStillPresent})`
