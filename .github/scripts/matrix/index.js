const {appendFileSync} = require('node:fs');

class Matrix
{
    include = [];
    #disabledRunners = Object.create(null);

    constructor(exclusions = {})
    {
        for (const [platform, labels] of Object.entries(exclusions))
            this.#disabledRunners[platform] = new Set(
                (labels ?? '').split('\n').map(label => label.trim()));
    }

    add(platform, runner, properties)
    {
        if (!this.#disabledRunners[platform]?.has(runner))
            this.include.push({'runs-on' : runner, ...properties});
    }

    write(output = process.env.GITHUB_OUTPUT)
    {
        // An empty output lets callers skip the job before Actions expands the matrix.
        const hasTargets = this.include.length > 0;
        const matrix = hasTargets ? JSON.stringify({include : this.include}) : '';
        appendFileSync(output, `matrix=${matrix}\n`);
    }
}

module.exports = {Matrix};
