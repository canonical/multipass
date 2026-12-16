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

module.exports = { Matrix };
