# HCS `launch` timed out without an IPv4 address after 449 PBT steps; deleted VMs leak `Permanent` IPv4 neighbor entries

## Summary

During a 2-hour live property-based testing (PBT) campaign on Windows with the `hcs` backend, Multipass verified **449 consecutive steps** (67 launches, 32 clones, plus snapshots, restores, suspends, restarts, and deletes) before **step `#449`** (`multipass launch --name pbt-7c0ck779 --cpus 1 --memory 1792M --disk 8576M noble`) timed out after 300 seconds waiting for SSH (exit code `75`) and left the instance in `Unknown` with no IPv4 address.

Follow-up diagnostics ruled out permanent `/24` Windows ICS DHCP exhaustion, but confirmed a related HCS resource leak: deleting an HCS instance removes its HNS endpoint without removing its `Permanent` IPv4 ARP neighbor entry on the host vNIC (`vEthernet (Multipass vNetwork (zone1))`). At the end of the run, **95 `Permanent` IPv4 neighbor entries** remained on `zone1` with zero VMs running.

## Environment

- Host: Windows 11 Pro x64, build 26200, HCS backend (`local.driver=hcs`)
- Client and daemon: `1.18.0-dev.1238+g6d634a80.win` (with the HCS idempotent-suspend fix applied)
- Ubuntu image: Noble (`24.04 LTS`)
- Network: `Multipass vNetwork (zone1)`, type `ICS`, subnet `10.97.0.0/24` (`GatewayAddress: 10.97.0.1`)
- Live PBT campaign: seed `61206`, `--steps 2000 --max-instances 10 --max-running 5 --ssh-stabilization-ms 30000`
- Failure signature:
  ```text
  ModelDivergence(cmd=Launch, expected=Success, actual=UnclassifiedExit(75), mismatches={LifecycleState, Ipv4Liveness, InfoRuntimeField, BootIdentity(MissingOrEmpty)})
  ```

## Observed failure and timeline

Step `#448` (`multipass delete --force --all`) emptied the daemon cleanly. Step `#449` then launched `pbt-7c0ck779` (MAC `52-54-00-41-f9-3a`, endpoint `db4bdbf0-dc14-407f-9780-52540041f93a`):

- **18:31:41** — HCS compute system created and started; HNS endpoint created and attached to `Multipass vNetwork (zone1)` (`TotalEndpoints: 247`, `CurrentEndpointCount: 1`).
- **18:31:42** — Windows System event 102: `Networking driver in pbt-7c0ck779 is loaded and the protocol version is negotiated to the most recent version`.
- **18:31:51** — Normal `+10 s` NIC disconnect/reconnect on the vSwitch (guest `netplan`/`hv_netvsc` initialization).
- **18:31:41 – 18:36:41** — `wait_until_ssh_up()` polled for 300 seconds while HCS reported the compute system `running`. No IPv4 address was ever observed for `pbt-7c0ck779`.
- **18:36:41** — `pbt-7c0ck779` transitioned from `starting` to `unknown`; `multipass launch` exited with code `75` (`Timed out waiting for SSH.`), and subsequent `list`/`info` reported `state: Unknown` and `ipv4: []`.

## Diagnostic findings

1. **Not permanent ICS DHCP exhaustion:** Ten minutes after the failure, launching a fresh VM on `zone1` (`repro-zone1`) acquired `10.97.0.240` and brought SSH up in 16 seconds, and launching on `zone2` (`repro-zone2`) succeeded with `10.97.1.101`. Across the 449 passing steps of the campaign, 101 unique IPv4 addresses were observed and **28 addresses were reused** across VMs.
2. **Confirmed `Permanent` IPv4 neighbor leak on HCS delete:** Immediately after cleanup (`0` running or existing VMs), `Get-NetNeighbor` on `vEthernet (Multipass vNetwork (zone1))` reported **141 IPv4 neighbor entries** in `10.97.0.0/24`: **94 `Permanent`** (95 after `repro-zone1`) and **47 `Unreachable`**, pointing to MAC addresses of already-deleted VMs.
3. **Why the exact cause of `pbt-7c0ck779`'s missing IPv4 remains open:** The 2-hour campaign ran with `--verbosity debug`, whereas `HCSVirtualMachine::management_ipv4()` logs IP discovery at `trace` level. No neighbor entry for `52-54-00-41-f9-3a` existed after cleanup, so the failure was either an intermittent Windows ICS DHCP drop/stall or a guest boot hang after the `+10 s` link flap.

## Root cause (neighbor leak) and code references

- [`HCSVirtualMachine::maybe_create_compute_system()`](../src/platform/backends/hcs/hcs_virtual_machine.cpp#L312-L314) and [`HCSVirtualMachine::start()`](../src/platform/backends/hcs/hcs_virtual_machine.cpp#L430-L432) call `remove_management_ipv4_neighbors(primary_network_guid, desc.default_mac_address)` before cold-starting an existing VM.
- However, [`HCSVirtualMachineFactory::remove_resources_for_impl()`](../src/platform/backends/hcs/hcs_virtual_machine_factory.cpp#L114-L118) and [`release_hcs_resources()`](../src/platform/backends/hcs/hcs_virtual_machine_resources.cpp#L145-L195) terminate the compute system and delete the HNS endpoint without removing the deleted instance's `Permanent` IPv4 neighbor entry from the zone's host vNIC.
- [`HCSVirtualMachine::management_ipv4()`](../src/platform/backends/hcs/hcs_virtual_machine.cpp#L608-L615) resolves the VM's management IPv4 via [`permanent_ipv4_neighbor()`](../src/platform/backends/shared/windows/network_utils.cpp#L78-L86), which matches only `NlnsPermanent` entries on the zone's host interface.

## Suggested fix

1. **Clean up `Permanent` IPv4 neighbor entries on instance deletion:** Before deleting the named HNS endpoint(s) in `release_hcs_resources()` (or `HCSVirtualMachineFactory::remove_resources_for_impl()`), query each endpoint's MAC address and network GUID (or pass the instance's MAC and network GUID) and call `remove_management_ipv4_neighbors()` so deleted instances do not leave stale `Permanent` ARP entries on the host vNIC.
2. **Improve observability on IP lookup failures:** Log at `debug` (throttled) when `management_ipv4()` finds no `Permanent` neighbor entry for a running VM (or check whether a non-`Permanent` neighbor exists for that MAC) so intermittent DHCP/neighbor failures can be distinguished from guest boot hangs without full `trace` logging.
3. **Reproduce with `--verbosity trace` if the launch timeout recurs:** Capture full `management_ipv4()` and HCN trace logs if a future long-running HCS campaign hits exit code `75` again.

## PBT trace

- Trace artifact: [`traces/hcs-launch-no-ipv4-and-neighbor-leak.trace.json`](traces/hcs-launch-no-ipv4-and-neighbor-leak.trace.json)
- Seed: `61206`, failing step `#449` (`multipass launch --name pbt-7c0ck779 --cpus 1 --memory 1792M --disk 8576M noble`), 449 prior steps verified.

To inspect or replay the trace against a disposable HCS daemon (note: `--remove-all-instances` deletes all instances managed by the target daemon):

```powershell
$pbt = ".\tools\pbt\target\release\multipass-pbt.exe"
$mp  = ".\build\bin\multipass.exe"
& $pbt replay .\bug-reports\traces\hcs-launch-no-ipv4-and-neighbor-leak.trace.json `
    --adapter cli --multipass-bin $mp --ssh-stabilization-ms 30000 --remove-all-instances
```
