'use strict';

const {main, escapeAnnotation} = require('./retry');

main().then(
    (code) => { process.exitCode = code; },
    (error) => {
        process.stdout.write(
            `::error title=CI retry::${escapeAnnotation(String(error.stack || error))}\n`);
        process.exitCode = 1;
    },
);
