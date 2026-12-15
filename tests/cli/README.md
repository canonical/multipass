# Multipass CLI tests

Multipass CLI tests test the user-facing CLI functionality by using `multipass` like a user would do.

The tests are divided into separate suites based on the functionality/command.

## Installing the tests

The tests are located in the Multipass repository, and do not require anything from the repository except for itself, i.e. the `tests/cli` folder.

All the runtime dependencies for the tests are listed in the `pyproject.toml` file, under `project.dependencies`. The following command installs the dependencies:

```bash
python3 -m venv .venv
source ./.venv/bin/activate
pip install -e ./tests/cli
```

### Rust dependency in Windows

One of the python dependencies in Windows is a Rust library. Therefore, the Rust toolchain needs to be present to satisfy the Python deps in Windows:

```pwsh
choco install rust-ms
```

### `sudo` requirement

Controlling the Multipass service and running the Multipass daemon needs superuser privileges. Hence, `sudo` (or `gsudo` in Windows) needs to be available in the environment. The test harness will prompt for an initial `sudo` escalation and will keep the `sudo` ticket alive for the duration of the tests. The tests themselves will run as non-privileged but some parts, like spawning the daemon process, or removing a `root` owned directory will escalate privileges as needed.

## Unit tests for the harness

The harness unit tests are in the sibling `cli-test-ut` directory under `tests`. They use mocked daemon controllers and do not require an installed Multipass daemon or elevated privileges.

After installing the dependencies above, run the following from the repository root:

```shell
cd tests
python -m pytest cli-test-ut
```

Use `python -m pytest` so the `tests` directory is on Python's import path. Keeping these tests outside the `cli` directory prevents them from inheriting the CLI integration tests' autouse fixtures.

## To run

The tests support running on installed versions of Multipass on Linux (snap), macOS (package), Windows (MSI package). Additionally, the tests also support running on a source-built version of Multipass, which is referred to as `standalone` mode.

The test suite has dedicated platform-specific code for interacting with the installed Multipass. These are referred as `daemon controller`s in the Multipass CLI test terminology. There are four daemon controllers at the moment, namely:

- `snap`: Interacts with the snap-installed Multipass for test governance
- `winsvc`: Windows Service based (Windows MSI Package)
- `launchd`: Launchd-based installations (macOS package)
- `standalone`: Source-built version of the Multipass, either installed to an arbitrary location, or in a build folder

By default, the CLI tests would pick the appropriate daemon controller for the platform, i.e. `snap` for Linux, `winsvc` for Windows, `launchd` for macOS. It's possible to override this explicitly by using the `--daemon-controller` flag.

Below are example test run invocations for each platform (hence for each daemon controller).

### Linux, snap

```bash
pytest tests/cli # or pass `--daemon-controller=snap` explicitly
```

### macOS, launchd

```bash
pytest tests/cli # or pass `--daemon-controller=launchd` explicitly
```

### Windows, Windows Service

```bash
pytest tests/cli # or pass `--daemon-controller=winsvc` explicitly
```

### Standalone (all platforms)

Standalone mode needs the additional `--bin-dir` option as it needs to know where to look for the `multipassd` and `multipass` binaries. The path must contain both.

```bash
pytest tests/cli/ --daemon-controller=standalone --bin-dir=build/bin
```

By default, the `standalone` mode uses a temporary directory (e.g. `/tmp/tmp2pwysbvk`) as the `MULTIPASS_STORAGE_DIR`, which would be automatically removed after the test session ends. To override this, `--storage-dir` option can be used. The directory contents are **not removed** after the test session when the `--storage-dir` is explicitly specified. This can be used for saving time for repeated testing sessions.

### Running tests selectively

All suites have a dedicated `pytest.mark` attached to them. All the markers are listed in the `pyproject.toml/tool.pytest.ini_options.markers` section. They can also be listed by using the pytest's `--markers` command:

```bash
pytest tests/cli --markers

# @pytest.mark.snapshot: Snapshot tests.
# @pytest.mark.clone: Clone tests.
# ...
pytest tests/cli -m snapshot # only run snapshot tests
```

Another way is to be specific about test file to run:

```bash
pytest tests/cli/cli_version_test.py

# cli_version_test.py ✓✓                                                 100% ██████████
#
# Results (24.91s):
#       2 passed
```

Also, it's possible to use pytest keyword expression by `-k`:

```bash
pytest tests/cli -k "shell_test"

# collected 310 items / 309 deselected / 1 selected
#
# cli_shell_test.py ✓                                                    100% ██████████
#
# Results (161.59s (0:02:41)):
#       1 passed
#     309 deselected
```

See [pytest](https://docs.pytest.org/en/6.2.x/usage.html)'s documentation about [Specifying tests / selecting tests](https://docs.pytest.org/en/6.2.x/usage.html#specifying-tests-selecting-tests) to learn more.

### Feature-dependent tests

Use `@requires_feature("debian_images")`, imported from `cli.multipass`, on tests
or classes that require a feature. It checks the Multipass version and host
architecture against `multipass/feature_versions.py` and skips unsupported tests
before fixtures run, so no VM is launched for a skipped test.

When only particular parameter values need a feature, use
`pytest.param(value, marks=requires_feature("blueprints"))` instead of skipping
inside the test body.

### Repeating the failed tests

Append `--last-failed` to the test run command, like as follows:

```bash
pytest tests/cli --last-failed
```

The runner will only run the tests that failed in the last test run.

### Increasing verbosity

By default, the tests run silently and only report the PASS/FAIL status, unless a failure happens. The following additional flags can be used to selectively increase the verbosity of the output from the test run:

#### `--print-cli-output`

Prints the output from the `multipass` command as the tests being executed.

#### `--print-daemon-output`

Prints the output from the `multipassd`, the multipass daemon.

#### `--print-all-output`

Shorthand for `--print-cli-output --print-daemon-output`.

#### `--log-level`

The test code also utilizes `logging` to provide additional details. This can be enabled via setting the pytest's log level:

```bash
pytest tests/cli/ --log-level=DEBUG # INFO, TRACE, WARN..

# DEBUG    root:conftest.py:329 store_config :: final config namespace(vm=namespace(cpus='2', memory='1G', disk='6G', image='noble'), retries=namespace(launch=3), timeouts=namespace(launch=600, stop=180, mount=180, restart=120, delete=90, exec=90, start=90, umount=45), bin_dir='/snap/bin', storage_dir='/var/snap/multipass/common/data/multipassd', print_daemon_output=False, print_cli_output=False, remove_all_instances=False, driver='qemu', daemon_controller='snap', data_dir='/var/snap/multipass/common/data/multipassd')
# DEBUG    root:conftest.py:418 environment_setup :: setup
# DEBUG    asyncio:selector_events.py:64 Using selector: EpollSelector
# DEBUG    root:multipassd_governor.py:219 multipassd-governor :: stop called
# DEBUG    root:multipassd_governor.py:163 multipassd-governor :: start called
# DEBUG    root:privutils.py:79 depth: 2
# DEBUG    root:privutils.py:93 module.__file__ = /workspace/multipass/tests/cli/multipass/certutils.py
# DEBUG    root:privutils.py:94 inferred PYTHONPATH = /workspace/multipass/tools
# DEBUG    root:multipassd_governor.py:64 multipassd-governor :: read_stream start
# DEBUG    root:multipassd_governor.py:301 b'images failed: cannot connect to the multipass socket\n'
# DEBUG    root:multipassd_governor.py:124 multipassd-governor :: monitor task exited (cancelled: False)
# DEBUG    root:multipassd_governor.py:219 multipassd-governor :: stop called
# [DEBUG] environment_setup :: teardown
```

### Other options

#### `--driver` option

By default, the CLI tests use the default driver for the platform. The `--driver` option can be used for testing different backends available in the platform.

```bash
pytest tests/cli/ --daemon-controller=snapd --driver=lxd # Test the `lxd` backend on Linux
```

```bash
pytest tests/cli/ --daemon-controller=winsvc --driver=hyperv # Test the `hyperv` backend on Windows
```

```bash
pytest tests/cli/ --daemon-controller=launchd --driver=applevz # Test the `applevz` backend on macOS
```

Some backends do not support all Multipass features. The test suite automatically skips tests that require unsupported features for a given driver:

| Feature       | Unsupported drivers       | Skipped marker  |
| ------------- | ------------------------- | --------------- |
| snapshots     | `lxd`, `applevz`          | `snapshot`      |
| suspend/restore | `applevz`               | `suspend`       |
| clone         | `lxd`                     | `clone`         |

#### `--remove-all-instances` flag

Additionally, there's a convenience flag called `--remove-all-instances`. The test executor would remove the instance storage directories (including backend-specific ones), like `vault/instances`, `qemu/vault/instances` while keeping the image cache and other things intact. This would allow reuse of a `MULTIPASS_STORAGE_DIR` without having adverse effects on future test runs due to persisted instances.

**Caution:** This flag will remove all the instances you have in the `MULTIPASS_STORAGE_DIR` for the daemon controller.

```bash
pytest tests/cli/cli_tests.py --bin-dir build/bin/ --storage-dir=/tmp/multipass-test --remove-all-instances # would remove all instances in the `/tmp/multipass-test` before the test session.
```

#### Daemon health check

Before each CLI command, the test harness runs a lightweight daemon liveness probe (`multipass version` with a short timeout). If the daemon is believed to be up but does not respond, the session aborts immediately instead of hanging on the offending command's own timeout. The check is skipped when the daemon was intentionally stopped by the test.

- `--health-check-timeout` (default `5`): seconds to wait for the probe before treating the daemon as unresponsive.
- `--no-daemon-health-check`: disable the per-step health check.

### Setting default resources and parameters for the test VM

By default, the default VM is a `noble` VM with `6G` disk, `1G` memory and `2` cores. All of these parameters can be overridden by specifying `--vm-<option>` parameters listed below.

- `--vm-cpus`: CPU core count
- `--vm-memory`: Memory size
- `--vm-disk`: Disk size
- `--vm-image`: Image

### Timeout and retry attempt counts for commands

All commands have certain timeout values and retry attempts associated with them to provide a stable testing experience. This is to not fail when a certain command may fail a couple of times before succeeding (e.g. `launch` may fail while the daemon is starting), and it's considered fine. While the test code preemptively and defensively tries to remedy these, the `timeout` and `retry` attempts are still useful as a safety net.

#### Timeout values and `--cmd-timeout`

The `timeout` is how long to wait for a certain command to complete. This is enforced at process level and independent from the `--timeout` value the `multipass <command>` has. The timeout values are set on per command basis and each command can have a different timeout value (e.g., `600s` for launch, `60s`for `stop`.) The timeout is applied to per command invocation, so if there are `retries` each retry would get the timeout independently.

The defaults are listed below:

| Command              | Default timeout value |
| -------------------- | --------------------- |
| launch               | 600s                  |
| stop                 | 180s                  |
| mount                | 180s                  |
| restart              | 120s                  |
| delete               | 90s                   |
| exec                 | 90s                   |
| start                | 90s                   |
| unmount / umount     | 45s                   |
| <all other commands> | 30s                   |

`--cmd-timeouts` parameter can be used to change the defaults as follows:

```bash
pytest tests/cli/ --cmd-timeouts launch=300 start=180 alias=10
```

#### Retry attempts and `--cmd-retries`

The `retry` is how many times a certain command is going to be `retried` on failure until it's considered a failure. This is to prevent things like `launch` sometimes fails on first invocation because the daemon is not ready yet.

Right now, only the `launch` command has `3` retry attempts by default, while all other commands has `0`.

`--cmd-retries` parameter can be used to change the default as follows:

``` bash
pytest tests/cli/ --cmd-retries launch=5 exec=2
```

### Remarks

It's possible to do plethora of things with `pytest` flags. Refer to the [pytest's documentation](https://docs.pytest.org/en/6.2.x/usage.html) to learn more about how to meet your particular needs.

## Running CLI Tests in GitHub Actions

The CLI tests has a dedicated workflow in `.github/workflows/cli-tests.yaml` path. This workflow can be triggered either via `workflow_call` (i.e., from another workflow), or `workflow_dispatch` (i.e., manually). The workflow dispatch can be used as following:

```yaml
  DispatchCLITestsWorkflow:
    # The cli-tests.yaml workflow needs checks: write to write test reports.
    permissions:
      contents: read
      actions: read
      checks:  write
    secrets: inherit
    uses: ./.github/workflows/cli-tests.yml
    with:
      macos-pkg-url: https://example.com/macos/multipass.pkg
      windows-pkg-url: https://example.com/win/multipass.msi
      snap-channel: edge/pr1234
```

The `macos-pkg-url`, `windows-pkg-url` and `snap-channel` will determine the matrix to be dispatched. The platform will be skipped when the respective variable is unset.

The `pytest-extra-args` can be used to pass additional arguments to the pytest run, to e.g. enable additional debug output, or run a specific set of tests instead of the full test harness.

### Sharding

Each platform runs as 4 parallel shards, one runner per shard, using [`pytest-split`](https://github.com/jerry-git/pytest-split) with `--splitting-algorithm=least_duration`. The tests must therefore be independent of each other.

The balance comes from a table of per-test durations kept in the GitHub Actions cache under `cli-durations-<runner>-<daemon-controller>-<driver>-<run id>`:

1. `PrepareDurations` restores the table once per target and shares it with all four runners as a run artifact. On a cache miss it shares an empty table, so every runner uses the same cold split.
2. Each shard runs with `--store-durations --clean-durations`, which records only the tests it ran.
3. Only successful `main` runs with no `pytest-extra-args` publish timings. If KVM setup prevents a shard from running, the timing refresh is skipped. Otherwise, `SaveDurations` requires a timing file from every shard before replacing the baseline.

Filtered runs still use four shards. If fewer than four tests match, empty shards are expected. If no tests match at all, shard 1 fails the run.

To reproduce a shard locally, pass the same flags to `pytest`, e.g. `--splits=4 --group=2 --splitting-algorithm=least_duration --durations-path=<table>`.

The manual dispatch can be made through GitHub Web UI, GitHub API, or GitHub CLI. Below is an example how to trigger the cli-tests from GitHub CLI:

```sh
 # This will run the CLI tests against the snap edge channel only.
 gh workflow run -r feature/cli-tests "CLI Tests" -f snap-channel=edge
 # This will run the CLI tests against the Windows MSI package, and the macOS package.
 gh workflow run -r feature/cli-tests "CLI Tests" -f windows-pkg-url=https://multipass-ci.s3.amazonaws.com/pr4061/multipass-1.17.0-dev.550.pr4061%2Bg0239bc1f.win-win64.msi macos-pkg-url=https://multipass-ci.s3.amazonaws.com/pr4061/multipass-1.17.0-dev.550.pr4061%2Bg0239bc1f.mac-Darwin.pkg pytest-extra-args="--print-all-output"
```
