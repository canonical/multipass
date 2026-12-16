# Disabling CI runners

Set a GitHub Actions repository variable to exclude runner labels from the
Linux, macOS, Windows and CLI test matrices. Use `DISABLED_LINUX_RUNNERS`,
`DISABLED_MACOS_RUNNERS` or `DISABLED_WINDOWS_RUNNERS` for all events.
Append the event name to limit an exclusion to one trigger.

For example, set `DISABLED_LINUX_RUNNERS_SCHEDULE` to the following value
to skip scheduled s390x builds and CLI tests while keeping ppc64el enabled.

```text
self-hosted-linux-s390x-resolute-medium
# self-hosted-linux-ppc64el-resolute-medium
```

Use one exact label per line. The workflow combines both lists, so remove
or comment out the label in both lists to re-enable it. With no variables
set, the build matrices in [index.js](index.js) and the CLI matrix in
[cli-tests.yml](../../workflows/cli-tests.yml) use their defaults. Jobs with fixed
`runs-on` labels are outside these lists.

An empty matrix skips its jobs. Version upgrade tests run only after the
AMD64 snap is published. The macOS package job requires successful
artifact uploads for both Intel and Apple Silicon.

Run `node --test` in this directory to check matrix generation.
