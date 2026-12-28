'use strict';
// Retry logic for the `retry` action. index.js is the entry point; the
// functions are exported so the tests can exercise them directly.

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const readline = require('node:readline');
const {spawn} = require('node:child_process');

const SIGNATURES_DIR = path.join(__dirname, 'signatures');

class UsageError extends Error
{
}

function input(env, name)
{
    return (env[`INPUT_${name.toUpperCase()}`] || '').trim();
}

function parseInputs(env)
{
    const command = env['INPUT_COMMAND'] || '';
    if (!command.trim())
    {
        throw new UsageError('input "command" is required');
    }

    const maxAttemptsText = input(env, 'max-attempts') || '3';
    let maxAttempts = Number(maxAttemptsText);
    if (!Number.isInteger(maxAttempts) || maxAttempts < 1)
    {
        throw new UsageError(`invalid max-attempts: ${maxAttemptsText}`);
    }

    const allowScheduled = input(env, 'allow-retry-for-scheduled-runs').toLowerCase() || 'false';
    if (allowScheduled !== 'true' && allowScheduled !== 'false')
    {
        throw new UsageError(`invalid allow-retry-for-scheduled-runs: ${allowScheduled}`);
    }
    if (env.GITHUB_EVENT_NAME === 'schedule' && allowScheduled !== 'true')
    {
        maxAttempts = 1;
    }

    const backoffText = input(env, 'backoff') || '30,60';
    const backoff = backoffText.split(/[\s,]+/).filter(Boolean).map(Number);
    if (backoff.length === 0 || backoff.some((s) => !Number.isInteger(s) || s < 0))
    {
        throw new UsageError(`invalid backoff: ${backoffText}`);
    }

    const signatures = input(env, 'signatures').split(/[\s,]+/).filter(Boolean);

    return {
        command,
        label : input(env, 'label') || env.GITHUB_JOB || 'command',
        maxAttempts,
        backoff,
        signatures,
        workingDirectory : input(env, 'working-directory') || undefined,
    };
}

function loadPatterns(sets, dir = SIGNATURES_DIR)
{
    const patterns = [];
    for (const set of sets)
    {
        if (!/^[\w-]+$/.test(set))
        {
            throw new UsageError(`invalid signature set name: ${set}`);
        }
        const file = path.join(dir, `${set}.txt`);
        if (!fs.existsSync(file))
        {
            throw new UsageError(`unknown signature set: ${set}`);
        }
        for (const raw of fs.readFileSync(file, 'utf8').split(/\r?\n/))
        {
            const line = raw.trim();
            if (line && !line.startsWith('#'))
            {
                patterns.push(new RegExp(line, 'i'));
            }
        }
    }
    return patterns;
}

function findMatchInLine(line, patterns)
{
    for (const pattern of patterns)
    {
        const match = pattern.exec(line);
        if (match)
        {
            return match[0];
        }
    }
    return undefined;
}

async function findMatchInFile(file, patterns)
{
    const lines = readline.createInterface({
        input : fs.createReadStream(file, {encoding : 'utf8'}),
        crlfDelay : Infinity,
    });
    try
    {
        for await (const line of lines)
        {
            const match = findMatchInLine(line, patterns);
            if (match !== undefined)
            {
                return match;
            }
        }
    }
    finally
    {
        lines.close();
    }
    return undefined;
}

function backoffDelay(backoff, attempt, random = Math.random)
{
    const base = backoff[Math.min(attempt - 1, backoff.length - 1)];
    return Math.round(base * (0.75 + 0.5 * random()));
}

function escapeAnnotation(text)
{
    return text.replace(/%/g, '%25').replace(/\r/g, '%0D').replace(/\n/g, '%0A');
}

// Runs like a regular `run:` step: bash on Linux and macOS, pwsh on Windows,
// with the same flags and wrappers GitHub uses for those shells. node is
// started by the runner directly, so the command sees the step's real PATH.
function prepareCommand(command, dir, platform = process.platform)
{
    if (platform === 'win32')
    {
        const script = path.join(dir, 'command.ps1');
        fs.writeFileSync(
            script,
            [
                "$ErrorActionPreference = 'stop'",
                command,
                'if ((Test-Path -LiteralPath variable:\\LASTEXITCODE)) { exit $LASTEXITCODE }',
                '',
            ].join('\n'),
        );
        return {file : 'pwsh', args : [ '-NoProfile', '-NonInteractive', '-File', script ]};
    }
    const script = path.join(dir, 'command.sh');
    fs.writeFileSync(script, `${command}\n`);
    return {file : 'bash', args : [ '--noprofile', '--norc', '-eo', 'pipefail', script ]};
}

// Spawns the command, streaming its output to ours and to `logFile`.
// Resolves to the exit code; signal deaths map to 128 + signal number.
function runOnce({file, args}, {cwd, logFile, stdout, stderr, onChild})
{
    return new Promise((resolve) => {
        const log = fs.createWriteStream(logFile);
        // Own process group on POSIX, so a cancellation can signal the whole
        // command tree rather than just its shell.
        const child = spawn(file, args, {
            cwd,
            stdio : [ 'inherit', 'pipe', 'pipe' ],
            detached : process.platform !== 'win32',
        });
        onChild(child);
        child.stdout.on('data', (chunk) => {
            stdout.write(chunk);
            log.write(chunk);
        });
        child.stderr.on('data', (chunk) => {
            stderr.write(chunk);
            log.write(chunk);
        });
        let spawnError;
        child.on('error', (error) => { spawnError = error; });
        child.on('close', (code, signal) => {
            onChild(undefined);
            let rc = code;
            if (spawnError)
            {
                stderr.write(`Failed to start ${file}: ${spawnError.message}\n`);
                rc = 127;
            }
            else if (rc === null)
            {
                rc = 128 + (os.constants.signals[signal] || 0);
            }
            log.end(() => resolve(rc));
        });
    });
}

// The retry decisions, with side effects injected so tests can drive them.
async function retryLoop({
    run,
    findMatch,
    sleep,
    report,
    maxAttempts,
    backoff,
    matchRequired,
    label,
    random = Math.random,
})
{
    for (let attempt = 1;; attempt++)
    {
        const rc = await run(attempt);
        if (rc === 0)
        {
            return rc;
        }
        const failure = `${label}: attempt ${attempt}/${maxAttempts} failed`;
        let reason = `exit code ${rc}`;
        if (attempt >= maxAttempts)
        {
            report(`${failure} (${reason}); attempts exhausted`);
            return rc;
        }
        if (matchRequired)
        {
            const match = await findMatch();
            if (match === undefined)
            {
                report(`${failure} (${reason}); no retry signature matched`);
                return rc;
            }
            reason += `, matched "${match}"`;
        }
        const delay = backoffDelay(backoff, attempt, random);
        report(`${failure} (${reason}); retrying in ${delay}s`, true);
        await sleep(delay);
    }
}

async function main(env = process.env, io = {
    stdout : process.stdout,
    stderr : process.stderr
})
{
    let options;
    let patterns;
    try
    {
        options = parseInputs(env);
        patterns = loadPatterns(options.signatures);
    }
    catch (error)
    {
        if (error instanceof UsageError || error instanceof SyntaxError)
        {
            io.stdout.write(`::error title=CI retry::${escapeAnnotation(error.message)}\n`);
            return 2;
        }
        throw error;
    }

    const dir = fs.mkdtempSync(path.join(env.RUNNER_TEMP || os.tmpdir(), 'retry-'));
    const logFile = path.join(dir, 'output.log');
    const invocation = prepareCommand(options.command, dir);

    let child;
    let cancelSleep;
    let cancelled;
    const forward = (signal) => {
        cancelled = 128 + os.constants.signals[signal];
        if (child)
        {
            try
            {
                if (process.platform === 'win32')
                {
                    if (child.pid !== undefined)
                    {
                        spawn('taskkill', [ '/pid', String(child.pid), '/T', '/F' ], {
                            stdio : 'ignore',
                            windowsHide : true,
                        }).on('error', () => { child.kill(signal); });
                    }
                    else
                    {
                        child.kill(signal);
                    }
                }
                else
                {
                    process.kill(-child.pid, signal);
                }
            }
            catch
            {
                // Already gone.
            }
        }
        if (cancelSleep)
        {
            cancelSleep();
        }
    };
    const signals = [ 'SIGINT', 'SIGTERM' ];
    for (const signal of signals)
    {
        process.on(signal, forward);
    }

    try
    {
        const rc = await retryLoop({
            ...options,
            patterns,
            matchRequired : patterns.length > 0,
            run : async () => {
                const rc = await runOnce(invocation, {
                    cwd : options.workingDirectory,
                    logFile,
                    stdout : io.stdout,
                    stderr : io.stderr,
                    onChild : (c) => { child = c; },
                });
                if (cancelled !== undefined)
                {
                    throw Object.assign(new Error('cancelled'), {rc : cancelled});
                }
                return rc;
            },
            findMatch : () => findMatchInFile(logFile, patterns),
            sleep : (seconds) => new Promise((resolve) => {
                                     if (cancelled !== undefined)
                                     {
                                         resolve();
                                         return;
                                     }
                                     const timer = setTimeout(resolve, seconds * 1000);
                                     cancelSleep = () => {
                                         clearTimeout(timer);
                                         resolve();
                                     };
                                 }).then(() => {
                cancelSleep = undefined;
                if (cancelled !== undefined)
                {
                    throw Object.assign(new Error('cancelled'), {rc : cancelled});
                }
            }),
            report : (message, retrying) => {
                if (!retrying)
                {
                    io.stdout.write(`CI retry: ${message}\n`);
                    return;
                }
                io.stdout.write(`::warning title=CI retry::${escapeAnnotation(message)}\n`);
                if (env.GITHUB_STEP_SUMMARY)
                {
                    fs.appendFileSync(env.GITHUB_STEP_SUMMARY,
                                      `- :warning: CI retry: ${message}\n`);
                }
            },
        });
        return rc;
    }
    catch (error)
    {
        if (error.rc !== undefined)
        {
            return error.rc;
        }
        throw error;
    }
    finally
    {
        for (const signal of signals)
        {
            process.off(signal, forward);
        }
        fs.rmSync(dir, {recursive : true, force : true});
    }
}

module.exports = {
    UsageError,
    parseInputs,
    loadPatterns,
    findMatchInLine,
    findMatchInFile,
    backoffDelay,
    escapeAnnotation,
    prepareCommand,
    retryLoop,
    main,
};
