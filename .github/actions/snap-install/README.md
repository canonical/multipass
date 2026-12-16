# Install snap

Installs a snap from the store, retrying failed attempts with the
[retry](../retry) action. Use it instead of a bare `sudo snap install` so Snap
Store outages don't fail CI.

```yaml
- name: Install Snapcraft
  uses: ./.github/actions/snap-install
  with:
    name: snapcraft
    channel: stable
    classic: true
```

The job must check out the repository (at least `.github/actions`) before this
step. The action runs `sudo snap`, so it only works on Linux runners.

## Inputs

| Input | Default | Description |
|---|---|---|
| `name` | (required) | Snap to install. |
| `channel` | empty | Channel to install from. Empty uses the store default. |
| `classic` | `false` | Install with classic confinement. |
| `operation` | `install` | `install` installs; `refresh` requires an installed snap; `ensure-channel` installs if absent and refreshes otherwise. |
| `flags` | empty | Extra flags for `snap install` / `snap refresh`, e.g. `--cohort=+`. |

Any failure is retried: up to 3 attempts, waiting 30s and then 60s, and never on
scheduled runs. Installing a snap that is already present succeeds without
contacting the store when `operation` is `install`.

## Pre-installing for third-party actions

Some third-party actions install snaps without retries. Pre-install the same
snap, channel and flags first so the action finds it already in place. For
example, `canonical/setup-lxd` refreshes `lxd` from `latest/candidate`:

```yaml
- name: Pre-install LXD
  uses: ./.github/actions/snap-install
  with:
    name: lxd
    channel: latest/candidate
    operation: ensure-channel
    flags: --cohort=+

- name: Install LXD
  uses: canonical/setup-lxd@<sha>
```

**Known limitation:** Pre-installation protects the initial install or refresh,
but the pinned `setup-lxd` action still runs `snap refresh lxd` without retries.
That command queries the Snap Store even when LXD is up to date, so a Store
outage can still fail the job. [canonical/setup-lxd#51](https://github.com/canonical/setup-lxd/pull/51)
proposes retrying both installation and refresh in the upstream action.
