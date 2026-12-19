#!/usr/bin/env bash
# Fail if the build output piped to stdin shows C++ being recompiled.
# The output is echoed as it arrives, so the build log stays visible.
#
# Usage: cmake --build <build-dir> | check-build-invalidation.sh
# Run it with pipefail so that a failing build also fails the step.
set -euo pipefail

if awk '{ print; fflush() } /Building CXX/ { found = 1 } END { exit !found }'; then
    echo "::error::Running the tests caused C++ code to be recompiled. See this step's log for how to fix it."
    cat <<'EOF'
A test step modified files that C++ objects depend on (e.g. generated headers),
so the build was no longer up to date after the tests.

To find the cause, reproduce it locally:
  1. cmake --build <build-dir>
  2. Run the tests as this job does (start with ctest)
  3. ninja -C <build-dir> -d explain
     The "ninja explain:" lines name the files that triggered the rebuild.

To fix it, make the tests write their outputs outside the files used by the C++
build. For example, Cargo tests use a separate CARGO_TARGET_DIR; see
CARGO_TEST_ENV in rxx/CMakeLists.txt.
EOF
    exit 1
fi
