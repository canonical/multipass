#!/usr/bin/env bash
set -euo pipefail

# Run the real build: a dry run cannot tell whether Cargo will update its outputs.
cmake --build . --target "$1" | awk '
    { print; fflush() }
    /Building CXX (object|precompiled header) / { rebuilt++ }
    END {
        if (rebuilt) {
            print "::error::Unexpected C++ compilation after tests. Compile steps: " rebuilt
            exit 1
        }
    }
'
