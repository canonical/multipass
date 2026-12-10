(reference-command-line-interface-info)=
# info

The `multipass info` command shows properties of instances and snapshots.

For example:

```{terminal}
:prompt: ">"

multipass info calm-squirrel

Name:           calm-squirrel
State:          Running
Zone:           zone1
Snapshots:      0
IPv4:           10.97.0.76
Release:        Ubuntu 26.04 LTS
Image hash:     dced94c031cc (Ubuntu 26.04 LTS)
CPU(s):         1
Load:           0.16 0.09 0.08
Disk usage:     2.2GiB out of 4.8GiB
Memory usage:   169.8MiB out of 950.4MiB
Mounts:         --
```

or, in case of a snapshot:

```{terminal}
:prompt: ">"

multipass info relative-lion.snapshot3

Snapshot:       snapshot3
Instance:       relative-lion
CPU(s):         1
Disk space:     5.0GiB
Memory size:    1.0GiB
Mounts:         --
Created:        2023-10-30T13:31:37.239Z
Parent:         snapshot1
Children:       --
Comment:        Before restoring snapshot2
```

To obtain information on all the snapshots of an instance, you can specify the name of the instance and add the `--snapshots` option to the command.

With no positional arguments, `multipass info` displays information on all the instances. If you add the `--snapshots` flag and no positional arguments, the command displays information on all the snapshots of all instances.

The `--format` option allows to choose how the output is formatted. The available options are a human-readable `table`, or machine-readable formats: `json`, `yaml` or `csv`.

```{note}
The `json`, `csv` and `yaml` formats cover regular output only. Errors and log messages are printed to the standard error stream as plain text, with failures signaled by a non-zero exit status.
```

For example:

```{terminal}
:prompt: ">"
:scroll:

multipass info --format yaml calm-squirrel

errors:
  - ~
calm-squirrel:
  - state: Running
    zone:
      name: zone1
      available: true
    snapshot_count: 0
    image_hash: dced94c031cc1f23dee14419a3723a5b110df9938de0ac31913a2bfd07c755b4
    image_release: 26.04 LTS
    release: Ubuntu 26.04 LTS
    cpu_count: 1
    load:
      - 0.04
      - 0.06
      - 0.06
    disks:
      - sda1:
          used: 2402924032
          total: 5120138752
    memory:
      usage: 178364416
      total: 996544512
    ipv4:
      - 10.97.0.76
    mounts: ~
```

For a description of each field in the output, see {ref}`Instance and snapshot details <reference-instance-and-snapshot-details>`.

---

The full `multipass help info` output explains the available options:

```{code-block} text
Usage: multipass info [options] <instance>[.snapshot] [<instance>[.snapshot] ...]
Display information about instances or snapshots

Options:
  -h, --help         Displays help on commandline options
  -v, --verbose      Increase logging verbosity. Repeat the 'v' in the short
                     option for more detail. Maximum verbosity is obtained with
                     4 (or more) v's, i.e. -vvvv.
  --snapshots        Display detailed information about the snapshots of
                     specified instances. This option has no effect on snapshot
                     arguments. Omit instance/snapshot arguments to obtain
                     detailed information on all the snapshots of all instances.
  --format <format>  Output info in the requested format.
                     Valid formats are: table (default), json, csv and yaml. The
                     json, csv and yaml formats cover regular output only.
                     Errors and log messages are printed to the standard error
                     stream as plain text, with failures signaled by a non-zero
                     exit status.

Arguments:
  instance/snapshot  Names of instances or snapshots to display information
                     about
```

```{seealso}
{ref}`Availability zone <explanation-availability-zone>`, {ref}`Instance and snapshot details <reference-instance-and-snapshot-details>`, {ref}`Instance states <reference-instance-states>`, [`list`](reference-command-line-interface-list)
```
