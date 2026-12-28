# Retry

Runs a command and retries it when it fails. Use it for CI steps that fail
because of the network, package mirrors, or the Snap Store rather than because
of the change under test.

```yaml
- name: Configure (multipass)
  uses: ./.github/actions/retry
  with:
    label: snapcraft pull multipass
    command: /snap/bin/snapcraft pull --use-lxd multipass
    signatures: network,snapd-race
    max-attempts: 5
    backoff: 30,60,120
```

The job must check out the repository (at least `.github/actions`) before this
step.

## Inputs

| Input | Default | Description |
|---|---|---|
| `command` | (required) | Command to run: bash on Linux and macOS, pwsh on Windows. |
| `label` | job id | Name shown in retry annotations. |
| `max-attempts` | `3` | Maximum attempts, including the first one. |
| `allow-retry-for-scheduled-runs` | `false` | Apply the usual retry policy to scheduled runs. |
| `backoff` | `30,60` | Base seconds to wait before each retry (±25% jitter); the last value repeats. |
| `signatures` | empty | Comma-separated signature sets. Empty retries on any failure. |
| `working-directory` | empty | Directory to run the command in. |

## Behaviour

- **Commands** run like a normal `run:` step: bash with `-eo pipefail` on Linux
  and macOS, pwsh with `$ErrorActionPreference = 'stop'` on Windows. The action
  is a JavaScript action, so the runner starts it directly and the command sees
  the step's real `PATH`. A Git Bash wrapper would put Git's `link.exe` ahead of
  the MSVC linker.
- **Signatures**: with `signatures` set, a failure is retried only if the
  combined stdout and stderr match a line from one of the sets. Any other
  failure fails the step immediately with the command's exit code.
- **Exit codes** are passed through in full, including 32-bit Windows codes. A
  command killed by a signal exits with `128 + signal`.
- **Cancellation**: when the job is cancelled, the action signals the whole
  command process group and stops without retrying.
- **Visibility**: each retry emits a `CI retry` warning annotation and a line in
  the step summary, naming the attempt and the matched signature. On failure,
  the log says whether attempts ran out or no retry signature matched.
- **Scheduled runs** (`schedule` event) make one attempt by default so nightly
  CI exposes infrastructure failures. Set `allow-retry-for-scheduled-runs: true`
  on a step to use its configured attempts, signatures and backoff instead.

## Choosing a policy

- Steps that only install or download something can retry on any failure (leave
  `signatures` empty).
- Steps that can also fail because of the change under test (configure, build,
  publish) should set `signatures`, so a real failure isn't retried.
- Make retried commands safe to re-run. For example, the snap publish step
  records uploaded snaps and skips them on the next attempt.

## Signature sets

Each file in [`signatures/`](signatures) is a set: one case-insensitive
JavaScript regex per line, with `#` comments and blank lines ignored.

| Set | Covers |
|---|---|
| `network` | Connectivity, apt mirror, Snap Store and vcpkg bootstrap failures |
| `snapd-race` | snapd auto-refresh race in Snapcraft's LXD integration |
| `store-upload` | Store-side errors while processing `snapcraft upload` |
| `file-lock` | Windows files briefly locked by another process |

Add a pattern only after seeing it in a real CI log, and keep it specific
enough that it can't match ordinary compiler or test output. To add a set,
create `signatures/<name>.txt` and pass `<name>` in `signatures`.

## Tests

The tests use node's built-in runner and need no `npm install`:

```sh
cd .github/actions/retry
node --test
```

They cover the input parsing and retry decisions, run `index.js` end to end
with real shells, and check every signature set against lines copied from real
CI failures. Each pattern must match at least one example in
`INFRASTRUCTURE_LINES`, and none may match the genuine failures in
`GENUINE_FAILURE_LINES`. Add the log line that motivated a new pattern there,
along with any genuine failure it should not match.

Whenever `.github/actions/` changes, `.github/workflows/ci-actions-tests.yml`
runs the retry tests and smoke test on Linux, Windows and macOS. Only Linux
also runs the `snap-install` tests.
