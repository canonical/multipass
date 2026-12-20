'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {spawn, spawnSync} = require('node:child_process');
const {once} = require('node:events');

const retry = require('../retry');

const INDEX = path.join(__dirname, '..', 'index.js');
const isWindows = process.platform === 'win32';

function tempDir(t)
{
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'retry-test-'));
    t.after(() => fs.rmSync(dir, {recursive : true, force : true}));
    return dir;
}

test('parseInputs', async (t) => {
    await t.test('applies defaults', () => {
        const options = retry.parseInputs({INPUT_COMMAND : 'true', GITHUB_JOB : 'build'});
        assert.deepEqual(options, {
            command : 'true',
            label : 'build',
            maxAttempts : 3,
            backoff : [ 30, 60 ],
            signatures : [],
            workingDirectory : undefined,
        });
    });

    await t.test('parses lists', () => {
        const options = retry.parseInputs({
            INPUT_COMMAND : 'true',
            'INPUT_MAX-ATTEMPTS' : '5',
            INPUT_BACKOFF : '30, 60,120',
            INPUT_SIGNATURES : 'network, snapd-race',
        });
        assert.equal(options.maxAttempts, 5);
        assert.deepEqual(options.backoff, [ 30, 60, 120 ]);
        assert.deepEqual(options.signatures, [ 'network', 'snapd-race' ]);
    });

    await t.test('limits scheduled runs to one attempt by default', () => {
        const options = retry.parseInputs({
            INPUT_COMMAND : 'true',
            'INPUT_MAX-ATTEMPTS' : '5',
            GITHUB_EVENT_NAME : 'schedule',
        });
        assert.equal(options.maxAttempts, 1);
    });

    await t.test('rejects invalid values', () => {
        assert.throws(() => retry.parseInputs({}), retry.UsageError);
        assert.throws(() => retry.parseInputs({
            INPUT_COMMAND : 'true',
            'INPUT_ALLOW-RETRY-FOR-SCHEDULED-RUNS' : 'yes',
        }),
                      retry.UsageError);
        for (const value of ['0', '-1', '1.5', 'x'])
        {
            assert.throws(
                () => retry.parseInputs({INPUT_COMMAND : 'true', 'INPUT_MAX-ATTEMPTS' : value}),
                retry.UsageError,
            );
        }
        for (const value of ['-1', 'a,b', '1.5'])
        {
            assert.throws(() => retry.parseInputs({INPUT_COMMAND : 'true', INPUT_BACKOFF : value}),
                          retry.UsageError);
        }
    });
});

test('loadPatterns', async (t) => {
    await t.test('skips comments and blank lines, tolerates CRLF', (t) => {
        const dir = tempDir(t);
        fs.writeFileSync(path.join(dir, 'set.txt'),
                         '# comment\r\n\r\n  first  \r\nsecond [0-9]\r\n');
        const patterns = retry.loadPatterns([ 'set' ], dir);
        assert.deepEqual(
            patterns.map((p) => p.source),
            [ 'first', 'second [0-9]' ],
        );
        assert.ok(patterns.every((p) => p.ignoreCase));
    });

    await t.test('rejects unknown and malformed set names', () => {
        assert.throws(() => retry.loadPatterns([ 'no-such-set' ]), retry.UsageError);
        assert.throws(() => retry.loadPatterns([ '../network' ]), retry.UsageError);
    });
});

test('backoffDelay', async (t) => {
    await t.test('repeats the last value', () => {
        assert.deepEqual(
            [ 1, 2, 3, 4 ].map((attempt) => retry.backoffDelay([ 30, 60 ], attempt, () => 0.5)),
            [ 30, 60, 60, 60 ],
        );
    });

    await t.test('applies +-25% jitter and keeps 0 at 0', () => {
        assert.equal(retry.backoffDelay([ 60 ], 1, () => 0), 45);
        assert.equal(retry.backoffDelay([ 60 ], 1, () => 1), 75);
        assert.equal(retry.backoffDelay([ 0 ], 1, () => 1), 0);
    });
});

test('escapeAnnotation',
     () => { assert.equal(retry.escapeAnnotation('100%\r\nnext'), '100%25%0D%0Anext'); });

test('retryLoop', async (t) => {
    function harness({codes, match})
    {
        const calls = {runs : 0, sleeps : [], reports : []};
        const options = {
            run : async () => codes[calls.runs++],
            findMatch : async () => match,
            sleep : async (seconds) => calls.sleeps.push(seconds),
            report : (message) => calls.reports.push(message),
            maxAttempts : 3,
            backoff : [ 30, 60 ],
            label : 'step',
            random : () => 0.5,
        };
        return {calls, options};
    }

    await t.test('stops after success', async () => {
        const {calls, options} = harness({codes : [ 0 ]});
        assert.equal(await retry.retryLoop({...options, matchRequired : false}), 0);
        assert.equal(calls.runs, 1);
        assert.deepEqual(calls.reports, []);
    });

    await t.test('retries any failure without signatures', async () => {
        const {calls, options} = harness({codes : [ 1, 2, 0 ]});
        assert.equal(await retry.retryLoop({...options, matchRequired : false}), 0);
        assert.equal(calls.runs, 3);
        assert.deepEqual(calls.sleeps, [ 30, 60 ]);
        assert.deepEqual(calls.reports, [
            'step: attempt 1/3 failed (exit code 1); retrying in 30s',
            'step: attempt 2/3 failed (exit code 2); retrying in 60s',
        ]);
    });

    await t.test('returns the last exit code when attempts run out', async () => {
        const {calls, options} = harness({codes : [ 1, 1, 7 ]});
        assert.equal(await retry.retryLoop({...options, matchRequired : false}), 7);
        assert.equal(calls.runs, 3);
        assert.equal(calls.reports.at(-1),
                     'step: attempt 3/3 failed (exit code 7); attempts exhausted');
    });

    await t.test('does not retry an unmatched failure', async () => {
        const {calls, options} = harness({codes : [ 5 ], match : undefined});
        assert.equal(await retry.retryLoop({...options, matchRequired : true}), 5);
        assert.equal(calls.runs, 1);
        assert.deepEqual(calls.reports, [
            'step: attempt 1/3 failed (exit code 5); no retry signature matched',
        ]);
    });

    await t.test('retries a matched failure and reports the match', async () => {
        const {calls, options} = harness({codes : [ 5, 0 ], match : 'Network is unreachable'});
        assert.equal(await retry.retryLoop({...options, matchRequired : true}), 0);
        assert.deepEqual(calls.reports, [
            'step: attempt 1/3 failed (exit code 5, matched "Network is unreachable"); retrying in 30s',
        ]);
    });
});

// Lines copied from failed CI runs. Each must be recognised by its set.
const INFRASTRUCTURE_LINES = {
    network : [
        "('Connection aborted.', RemoteDisconnected('Remote end closed connection without response'))",
        ':: error: curl operation failed with error code 35 (SSL connect error).',
        'could not be fetched: 502  Bad Gateway [IP: 91.189.91.102 80]',
        "fatal: unable to access 'https://github.com/canonical/xterm.dart/': Failed to connect to github.com port 443 after 158 ms: Couldn't connect to server",
        'cause: tls handshake eof',
        'net/http: timeout awaiting response headers',
        '- Download snap "snapcraft" (19670) from channel "stable" (download too slow: 0.00 bytes/sec)',
        'cannot fetch assertion: got unexpected HTTP status code 408 via GET',
        "E: Failed to fetch http://archive.ubuntu.com/ubuntu/dists/noble/InRelease  Could not connect to archive.ubuntu.com:80 (2620:2d:4000:1::102). - connect (101: Network is unreachable)",
        'E: Failed to fetch http://security.ubuntu.com/ubuntu/dists/noble-security/InRelease  Connection failed [IP: 91.189.91.81 80]',
        "E: Failed to fetch http://ports.ubuntu.com/ubuntu-ports/dists/noble-security/main/i18n/Translation-en.xz  File has unexpected size (248684 != 249064). Mirror sync in progress? [IP: 104.18.0.1 80]",
        'E: Failed to fetch http://security.ubuntu.com/ubuntu/pool/main/p/python3.12/libpython3.12-minimal_3.12.3-1ubuntu0.19_amd64.deb  404  Not Found [IP: 91.189.91.83 80]',
        'A network related operation failed in a context of no network access.',
        'Failed to refresh package list: failed to run apt update.',
        'Cannot install all requested build packages: autoconf, autoconf-archive, automake, bison',
        "Error installing snap 'gnome-46-2404-sdk' from channel 'latest/stable'.",
        '::   Bootstrapping vcpkg failed with exit code: 1',
        'error: unable to contact snap store',
        '- Download snap "snapd" (28332) from channel "stable" (Get "https://api.snapcraft.io/api/v1/snaps/download/x.snap": read tcp 10.1.0.214:39726->185.125.190.105:443: read: connection reset by peer)',
        '- Download snap "snapd" (28332) from channel "stable" (Get "https://api.snapcraft.io/api/v1/snaps/download/x.snap": dial tcp 185.125.190.105:443: connect: connection timed out)',
        '- Ensure prerequisites for "yq" are available (cannot install snap base "core24": cannot query the store for updates: got unexpected HTTP status code 503 via POST to "https://api.snapcraft.io/v2/snaps/refresh")',
        '- Fetch and check assertions for snap "snapd" (28332) (Get "https://api.snapcraft.io/v2/assertions/snap-revision/x?max-format=0": context deadline exceeded (Client.Timeout exceeded while awaiting headers))',
    ],
    'snapd-race' : [
        'error: daemon is stopping to wait for socket activation',
        'Failed to wait for snap refreshes',
        'subprocess.TimeoutExpired: Command timed out',
    ],
    'store-upload' : [
        '  - binary_sha3_384: Error checking upload uniqueness.',
        'Issue encountered while processing your request: [500] Internal Server Error.',
    ],
    'file-lock' :
        [ 'The process cannot access the file because it is being used by another process.' ],
};

// Genuine failures from the same runs. No set may match them.
const GENUINE_FAILURE_LINES = [
    "/Users/runner/work/multipass/multipass/src/daemon/daemon.cpp:2605:67: error: lambda capture 'this' is not used [-Werror,-Wunused-lambda-capture]",
    "error: use of undeclared identifier 'cached_state'",
    ':: gmake: *** [Makefile:156: all] Error 2',
    'Failed to run snapcraft in instance',
    ':: error: curl operation failed with response code 403.',
    ':: error: curl operation failed with response code 404.',
    '::   Download failed, halting portfile.',
    'Could not symlink bin/idle3.15',
    'Failed to update packages.',
    'ninja: build stopped: subcommand failed.',
    ':: CMake Error: CMAKE_C_COMPILER not set, after EnableLanguage',
    '1 - multipass_gui_tests (Failed)',
    'FAILED tests/cli/cli_restart_test.py::TestRestart::test_restart_all_with_mixed_states - AssertionError: rohirrim-denethor-posse-2299 is not running after restart',
    "AssertionError: Failed: exec failed: ssh connection failed: 'Connection refused' (255)",
    "AssertionError: Could not check ['/home/ubuntu/tmp/file1.txt'] (exit 2): ls: cannot access '/home/ubuntu/tmp/file1.txt': No such file or directory",
    'ERROR: Could not find a version that satisfies the requirement rst2html (from versions: none)',
    'ValueError: not enough values to unpack (expected 3, got 1)',
    'ERROR: 2 CLI reference page(s) are out of date:',
    'Status: error while processing',
    '##[error]Process completed with exit code 1.',
];

test('signature sets', async (t) => {
    const sets = fs.readdirSync(path.join(__dirname, '..', 'signatures'))
                     .map((file) => path.basename(file, '.txt'));

    await t.test(
        'every set has examples',
        () => { assert.deepEqual(sets.sort(), Object.keys(INFRASTRUCTURE_LINES).sort()); });

    for (const [set, lines] of Object.entries(INFRASTRUCTURE_LINES))
    {
        await t.test(`${set} matches infrastructure failures`, () => {
            const patterns = retry.loadPatterns([ set ]);
            for (const line of lines)
            {
                assert.notEqual(retry.findMatchInLine(line, patterns), undefined, line);
            }
        });
    }

    await t.test('no set matches genuine failures', () => {
        const patterns = retry.loadPatterns(sets);
        for (const line of GENUINE_FAILURE_LINES)
        {
            assert.equal(retry.findMatchInLine(line, patterns), undefined, line);
        }
    });

    await t.test('every pattern is used by an example', () => {
        for (const set of sets)
        {
            for (const pattern of retry.loadPatterns([ set ]))
            {
                assert.ok(
                    INFRASTRUCTURE_LINES[set].some((line) => pattern.test(line)),
                    `${set}: no example for /${pattern.source}/`,
                );
            }
        }
    });
});

// End-to-end: run index.js the way the runner does, with real shells.
test('action', async (t) => {
    const shell = (bash, pwsh) => (isWindows ? pwsh : bash);

    function runAction(t, inputs, env = {})
    {
        const dir = tempDir(t);
        const summary = path.join(dir, 'summary.md');
        fs.writeFileSync(summary, '');
        const childEnv = {...process.env};
        for (const key of Object.keys(childEnv))
        {
            if (key.startsWith('INPUT_'))
            {
                delete childEnv[key];
            }
        }
        Object.assign(childEnv, {
            GITHUB_EVENT_NAME : 'pull_request',
            GITHUB_JOB : 'test-job',
            GITHUB_STEP_SUMMARY : summary,
            RUNNER_TEMP : dir,
            INPUT_BACKOFF : '0',
            ...env,
        });
        for (const [name, value] of Object.entries(inputs))
        {
            childEnv[`INPUT_${name.toUpperCase()}`] = value;
        }
        const result = spawnSync(process.execPath, [ INDEX ], {env : childEnv, encoding : 'utf8'});
        return {
            status : result.status,
            output : result.stdout + result.stderr,
            warnings : (result.stdout.match(/^::warning title=CI retry::/gm) || []).length,
            summary : fs.readFileSync(summary, 'utf8'),
            dir,
        };
    }

    await t.test('passes output through and succeeds', (t) => {
        const result = runAction(t, {command : 'echo visible-output'});
        assert.equal(result.status, 0);
        assert.match(result.output, /visible-output/);
        assert.equal(result.warnings, 0);
    });

    await t.test('retries a flaky command until it succeeds', (t) => {
        const dir = tempDir(t);
        const counter = path.join(dir, 'count');
        fs.writeFileSync(counter, '0');
        const result = runAction(
            t,
            {
                command : shell(
                    'n=$(cat "$COUNTER"); echo $((n + 1)) > "$COUNTER"; [ "$n" -ge 2 ]',
                    '$n = [int](Get-Content $env:COUNTER); Set-Content $env:COUNTER ($n + 1); if ($n -lt 2) { exit 1 }',
                    ),
            },
            {COUNTER : counter},
        );
        assert.equal(result.status, 0);
        assert.equal(fs.readFileSync(counter, 'utf8').trim(), '3');
        assert.equal(result.warnings, 2);
        assert.equal((result.summary.match(/CI retry/g) || []).length, 2);
    });

    await t.test('fails fast when the output matches no signature', (t) => {
        const result = runAction(t, {
            command : shell('echo "error: compile failed"; exit 7',
                            'Write-Output "error: compile failed"; exit 7'),
            signatures : 'network',
        });
        assert.equal(result.status, 7);
        assert.equal(result.warnings, 0);
        assert.match(result.output, /no retry signature matched/);
    });

    await t.test('retries when stderr matches a signature', (t) => {
        const result = runAction(t, {
            command : shell(
                'echo "E: Could not connect to archive.ubuntu.com:80" >&2; exit 5',
                "[Console]::Error.WriteLine('E: Could not connect to archive.ubuntu.com:80'); exit 5",
                ),
            signatures : 'network',
        });
        assert.equal(result.status, 5);
        assert.equal(result.warnings, 2);
        assert.match(result.output, /matched "Could not connect to"/);
        assert.match(result.output, /attempt 3\/3 failed .*attempts exhausted/);
    });

    await t.test('runs once when scheduled retries are disabled', (t) => {
        const result = runAction(t,
                                 {
                                     command : 'exit 4',
                                     'allow-retry-for-scheduled-runs' : 'false',
                                 },
                                 {GITHUB_EVENT_NAME : 'schedule'});
        assert.equal(result.status, 4);
        assert.equal(result.warnings, 0);
    });

    await t.test('uses the configured retry policy when scheduled retries are enabled', (t) => {
        const result = runAction(t,
                                 {
                                     command : 'echo "Connection aborted."; exit 4',
                                     'allow-retry-for-scheduled-runs' : 'true',
                                     'max-attempts' : '2',
                                     signatures : 'network',
                                 },
                                 {GITHUB_EVENT_NAME : 'schedule'});
        assert.equal(result.status, 4);
        assert.equal(result.warnings, 1);
        assert.match(result.output, /attempt 2\/2 failed .*attempts exhausted/);
    });

    await t.test('runs in the working directory', (t) => {
        const dir = tempDir(t);
        fs.mkdirSync(path.join(dir, 'wd'));
        const result = runAction(t, {
            command : shell('[ "$(basename "$PWD")" = wd ]',
                            "if ((Split-Path -Leaf $PWD) -ne 'wd') { exit 9 }"),
            'working-directory' : path.join(dir, 'wd'),
        });
        assert.equal(result.status, 0);
    });

    await t.test('stops at the first failing statement, like a run step', (t) => {
        const result = runAction(t, {
            command : shell('false\necho should-not-print',
                            "Write-Error 'boom'\nWrite-Output should-not-print"),
            'max-attempts' : '1',
        });
        assert.notEqual(result.status, 0);
        assert.doesNotMatch(result.output, /should-not-print/);
    });

    await t.test('reports invalid inputs as errors', (t) => {
        const result = runAction(t, {command : 'true', signatures : 'no-such-set'});
        assert.equal(result.status, 2);
        assert.match(result.output, /::error title=CI retry::unknown signature set: no-such-set/);
    });

    await t.test('cleans up its temporary files', (t) => {
        const result = runAction(t, {command : 'exit 0'});
        assert.deepEqual(
            fs.readdirSync(result.dir).filter((name) => name.startsWith('retry-')),
            [],
        );
    });

    await t.test('passes non-ASCII output through unchanged', {skip : isWindows}, (t) => {
        const result = runAction(t, {command : "printf 'caf\\xc3\\xa9\\n'"});
        assert.match(result.output, /café/);
    });

    await t.test('maps a signal death to 128 + signal', {skip : isWindows}, (t) => {
        const result = runAction(t, {command : 'kill -TERM $$', 'max-attempts' : '1'});
        assert.equal(result.status, 128 + os.constants.signals.SIGTERM);
    });

    await t.test('stops retrying when the job is cancelled', {skip : isWindows}, async (t) => {
        const dir = tempDir(t);
        const env = {...process.env, GITHUB_EVENT_NAME : 'pull_request', RUNNER_TEMP : dir};
        Object.assign(
            env,
            {INPUT_COMMAND : 'sleep 30', INPUT_BACKOFF : '30', 'INPUT_MAX-ATTEMPTS' : '3'});
        const child = spawn(process.execPath,
                            [ INDEX ],
                            {env, stdio : [ 'ignore', 'pipe', 'ignore' ]});
        let stdout = '';
        child.stdout.on('data', (chunk) => { stdout += chunk; });
        const started = Date.now();
        setTimeout(() => child.kill('SIGINT'), 500);
        const [code] = await once(child, 'close');
        assert.equal(code, 128 + os.constants.signals.SIGINT);
        assert.ok(Date.now() - started < 10000, 'cancellation should not wait for retries');
        assert.doesNotMatch(stdout, /::warning title=CI retry::/);
    });

    await t.test('preserves full Windows exit codes', {skip : !isWindows}, (t) => {
        // 0xC0000100 has a zero low byte: a shell that truncates exit codes to
        // 8 bits would turn this failure into success.
        const result = runAction(t, {command : 'cmd /c exit -1073741568', 'max-attempts' : '1'});
        assert.equal(result.status, 0xc0000100);
    });
});
