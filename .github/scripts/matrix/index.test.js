const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { mkdtempSync, readFileSync, rmSync } = require('node:fs');
const { tmpdir } = require('node:os');
const { join } = require('node:path');
const test = require('node:test');
const { Matrix, generate } = require('./index');

const context = {
  GITHUB_EVENT_NAME: 'pull_request',
  GITHUB_REF: 'refs/pull/1/merge',
  GITHUB_REPOSITORY: 'canonical/multipass'
};

test('Linux exclusions remove all matching build types and ignore commented labels', () => {
  const result = generate('linux', {
    ...context,
    DISABLED_LINUX_RUNNERS: ' ubuntu-latest \r\n# ubuntu-24.04-arm\nself-hosted-linux-s390x-resolute-medium'
  });
  assert.deepEqual(result.include.map(entry => entry['runs-on']),
    ['ubuntu-24.04-arm', 'self-hosted-linux-ppc64el-resolute-medium']);
});

test('disabling all Linux runners skips builds', () => {
  const env = {
    DISABLED_LINUX_RUNNERS: [
      'ubuntu-latest',
      'ubuntu-24.04-arm',
      'self-hosted-linux-ppc64el-resolute-medium',
      'self-hosted-linux-s390x-resolute-medium'
    ].join('\n')
  };
  const result = generate('linux', { ...context, ...env });
  assert.deepEqual(result.include, []);
});

test('Linux coverage is restricted to eligible upstream builds', () => {
  const coverage = overrides => generate('linux', { ...context, ...overrides })
    .include.some(entry => entry['build-type'] === 'Coverage');
  assert.equal(coverage({}), true);
  assert.equal(coverage({ GITHUB_EVENT_NAME: 'schedule' }), false);
  assert.equal(coverage({ GITHUB_EVENT_NAME: 'merge_group' }), false);
  assert.equal(coverage({ GITHUB_REF: 'refs/heads/release/1.0' }), false);
  assert.equal(coverage({ GITHUB_REPOSITORY: 'fork/multipass' }), false);
});

test('macOS runners can be disabled independently or together', () => {
  const runners = ['macos-26', 'macos-26-intel'];
  for (const disabled of [[], [runners[0]], [runners[1]], runners]) {
    const result = generate('macos', { DISABLED_MACOS_RUNNERS: disabled.join('\n') });
    const enabled = runners.filter(runner => !disabled.includes(runner));
    assert.deepEqual(result.include.map(entry => entry['runs-on']), enabled);
  }
});

test('disabling the only Windows runner skips both builds', () => {
  const result = generate('windows', { DISABLED_WINDOWS_RUNNERS: 'windows-2025' });
  assert.deepEqual(result.include, []);
});

test('a mixed matrix filters each platform independently and preserves job properties', () => {
  const matrix = new Matrix({
    DISABLED_LINUX_RUNNERS: 'windows-latest\nubuntu-latest',
    DISABLED_WINDOWS_RUNNERS: 'ubuntu-24.04-arm'
  });
  matrix.add('linux', 'ubuntu-latest', { label: 'AMD64' });
  matrix.add('linux', 'ubuntu-24.04-arm', { label: 'ARM' });
  matrix.add('windows', 'windows-latest', { label: 'Windows' });
  assert.deepEqual(matrix.include, [
    { 'runs-on': 'ubuntu-24.04-arm', label: 'ARM' },
    { 'runs-on': 'windows-latest', label: 'Windows' }
  ]);
});

function outputFile(t) {
  const dir = mkdtempSync(join(tmpdir(), 'matrix-'));
  t.after(() => rmSync(dir, { recursive: true }));
  return join(dir, 'outputs');
}

test('the Node entry point writes an empty value when there are no targets', t => {
  const output = outputFile(t);
  const env = {
    ...process.env,
    PLATFORM: 'windows',
    GITHUB_OUTPUT: output,
    DISABLED_WINDOWS_RUNNERS: 'windows-2025'
  };
  execFileSync(process.execPath, [__dirname], { env });
  assert.equal(readFileSync(output, 'utf8'), 'matrix=\n');
});

test('a populated matrix writes only its entries as a single JSON line', t => {
  const output = outputFile(t);
  const matrix = new Matrix({ GITHUB_OUTPUT: output });
  matrix.add('linux', 'ubuntu-latest', { label: 'a=b\nc' });
  matrix.write();
  assert.equal(readFileSync(output, 'utf8'), 'matrix=' + JSON.stringify({ include: matrix.include }) + '\n');
});
