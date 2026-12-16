const { appendFileSync } = require('node:fs');

class Matrix {
  include = [];
  #env;
  #disabledRunners = Object.create(null);

  constructor(env = process.env) {
    this.#env = env;
  }

  #isRunnerDisabled(platform, runner) {
    if (!this.#disabledRunners[platform]) {
      // The workflow combines platform-wide and event-specific exclusions.
      const labels = this.#env[`DISABLED_${platform.toUpperCase()}_RUNNERS`] || '';
      this.#disabledRunners[platform] = new Set(labels.split('\n').map(label => label.trim()));
    }
    return this.#disabledRunners[platform].has(runner);
  }

  add(platform, runner, properties) {
    if (!this.#isRunnerDisabled(platform, runner))
      this.include.push({ 'runs-on': runner, ...properties });
  }

  write() {
    // An empty output lets callers skip the job before Actions expands the matrix.
    const hasTargets = this.include.length > 0;
    const matrix = hasTargets ? JSON.stringify({ include: this.include }) : '';
    appendFileSync(this.#env.GITHUB_OUTPUT, `matrix=${matrix}\n`);
  }
}

function shouldRunCoverage(env) {
  const isUpstream = env.GITHUB_REPOSITORY === 'canonical/multipass';
  const isMergeQueue = env.GITHUB_EVENT_NAME === 'merge_group';
  const isNightly = env.GITHUB_EVENT_NAME === 'schedule';

  if (isMergeQueue || isNightly)
    return false;

  // PRs targeting a release branch still qualify because they use a pull request ref.
  const isReleaseBranch = env.GITHUB_REF.startsWith('refs/heads/release/');

  return isUpstream && !isReleaseBranch;
}

function addLinuxBuilds(matrix, env) {
  const amd64 = 'ubuntu-latest';
  const releaseRunners = [
    amd64,
    'ubuntu-24.04-arm',
    'self-hosted-linux-ppc64el-resolute-medium',
    'self-hosted-linux-s390x-resolute-medium'
  ];

  matrix.add('linux', amd64, { 'build-type': 'Debug', 'cmake-preset': 'ci-snap-debug' });

  for (const runner of releaseRunners)
    matrix.add('linux', runner, { 'build-type': 'Release', 'cmake-preset': 'ci-snap' });

  if (shouldRunCoverage(env))
    matrix.add('linux', amd64, { 'build-type': 'Coverage', 'cmake-preset': 'ci-snap-coverage' });
}

function addMacOSBuilds(matrix) {
  matrix.add('macos', 'macos-26', { name: 'macOS 26 (Apple Silicon)' });
  matrix.add('macos', 'macos-26-intel', { name: 'macOS 26 Sequoia (Intel Silicon)' });
}

function addWindowsBuilds(matrix) {
  for (const buildType of ['Debug', 'RelWithDebInfo'])
    matrix.add('windows', 'windows-2025', { name: 'Windows Server 2025', 'build-type': buildType });
}

function generate(platform, env = process.env) {
  const matrix = new Matrix(env);
  switch (platform) {
    case 'linux': addLinuxBuilds(matrix, env); break;
    case 'macos': addMacOSBuilds(matrix); break;
    case 'windows': addWindowsBuilds(matrix); break;
    default: throw new Error(`Unknown matrix platform: ${platform}`);
  }
  return matrix;
}

// CLI tests import Matrix and define their own targets in cli-tests.yml.
if (require.main === module)
  generate(process.env.PLATFORM).write();

module.exports = { Matrix, generate };
