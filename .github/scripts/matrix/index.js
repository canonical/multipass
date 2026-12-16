const { appendFileSync } = require('node:fs');

const amd64 = 'ubuntu-latest';
const s390x = 'self-hosted-linux-s390x-resolute-medium';

class Matrix {
  include = [];
  #env;
  #disabled = Object.create(null);

  constructor(env = process.env) {
    this.#env = env;
  }

  add(platform, runner, properties) {
    if (!this.#disabled[platform]) {
      const list = this.#env[`DISABLED_${platform.toUpperCase()}_RUNNERS`] || '';
      this.#disabled[platform] = new Set(list.split('\n').map(line => line.trim()));
    }
    if (!this.#disabled[platform].has(runner))
      this.include.push({ 'runs-on': runner, ...properties });
  }

  write() {
    const matrix = this.include.length ? JSON.stringify({ include: this.include }) : '';
    appendFileSync(this.#env.GITHUB_OUTPUT, `matrix=${matrix}\n`);
  }
}

function linux(matrix, env) {
  matrix.add('linux', amd64, { 'build-type': 'Debug', 'cmake-preset': 'ci-snap-debug' });

  for (const runner of [amd64, 'ubuntu-24.04-arm', 'self-hosted-linux-ppc64el-resolute-medium', s390x])
    matrix.add('linux', runner, { 'build-type': 'Release', 'cmake-preset': 'ci-snap' });

  if (!['merge_group', 'schedule'].includes(env.GITHUB_EVENT_NAME) &&
      !env.GITHUB_REF.startsWith('refs/heads/release/') &&
      env.GITHUB_REPOSITORY === 'canonical/multipass') {
    matrix.add('linux', amd64, { 'build-type': 'Coverage', 'cmake-preset': 'ci-snap-coverage' });
  }
}

function macos(matrix) {
  matrix.add('macos', 'macos-26', { name: 'macOS 26 (Apple Silicon)' });
  matrix.add('macos', 'macos-26-intel', { name: 'macOS 26 Sequoia (Intel Silicon)' });
}

function windows(matrix) {
  for (const type of ['Debug', 'RelWithDebInfo'])
    matrix.add('windows', 'windows-2025', { name: 'Windows Server 2025', 'build-type': type });
}

function generate(platform, env = process.env) {
  const matrix = new Matrix(env);
  switch (platform) {
    case 'linux': linux(matrix, env); break;
    case 'macos': macos(matrix); break;
    case 'windows': windows(matrix); break;
    default: throw new Error(`Unknown matrix platform: ${platform}`);
  }
  return matrix;
}

if (require.main === module)
  generate(process.env.PLATFORM).write();

module.exports = { Matrix, generate };
