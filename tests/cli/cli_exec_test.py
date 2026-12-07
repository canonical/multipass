#!/usr/bin/env python3
#
# Copyright (C) Canonical, Ltd.
#
# This program is free software; you can redistribute it and/or modify
# it under the terms of the GNU General Public License as published by
# the Free Software Foundation; version 3.
#
# This program is distributed in the hope that it will be useful,
# but WITHOUT ANY WARRANTY; without even the implied warranty of
# MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
# GNU General Public License for more details.
#
# You should have received a copy of the GNU General Public License
# along with this program.  If not, see <http://www.gnu.org/licenses/>.
#
#

"""Multipass command line tests for the `multipass launch`."""

import pytest

from cli.config import cfg
from cli.multipass import exec


@pytest.mark.exec
@pytest.mark.usefixtures("multipassd")
class TestExec:
    """CLI VM exec tests."""

    def test_exec_propagates_command_exit_code(self, instance):
        """Check if exec propagates exit code of the command executed in the VM"""
        assert exec(instance, "exit", "33").exitstatus == 33

    def test_exec_returns_all_output(self, instance, monkeypatch):
        """Check that exec returns all of a command's output, and its exit code,
        around and past 4096-byte boundaries, on both stdout and stderr.

        On Windows the harness captures the client's output through a pipe,
        which is where exec used to stall or drop output (see #5680).
        """
        # Avoid flooding CI logs with megabytes of 'x' when --print-all-output is set
        monkeypatch.setattr(cfg, "print_cli_output", False, raising=False)

        cases = [
            (4095, 3),
            (4096, 3),
            (4097, 3),
            (8192, 3),
            (65536, 2),
            (1048576, 1),
        ]
        redirects = {"stdout": "", "stderr": " >&2"}

        for stream, redirect in redirects.items():
            for size, attempts in cases:
                for attempt in range(attempts):
                    result = exec(
                        instance,
                        "sh",
                        "-c",
                        f"head -c {size} /dev/zero | tr '\\0' x{redirect}",
                        timeout=60,
                    )

                    context = f"{size} bytes on {stream}, attempt {attempt + 1}"
                    assert result.exitstatus == 0, context
                    assert len(result.content) == size, context
                    assert result.content == "x" * size, context
