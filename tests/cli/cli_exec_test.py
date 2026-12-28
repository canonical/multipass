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

import time

import pytest

from cli.multipass import exec


@pytest.mark.exec
@pytest.mark.usefixtures("multipassd")
class TestExec:
    """CLI VM exec tests."""

    def test_exec_propagates_command_exit_code(self, instance):
        """Check if exec propagates exit code of the command executed in the VM"""
        assert exec(instance, "exit", "33").exitstatus == 33

    def test_exec_returns_without_keypress(self, instance):
        with exec(
            instance, "sudo", "-n", "sh", "-c", "sleep 1; echo guest-done", interactive=True
        ) as child:
            child.expect_exact("guest-done", timeout=30)

            deadline = time.monotonic() + 10
            while child.isalive() and time.monotonic() < deadline:
                time.sleep(0.05)

            assert not child.isalive(), "exec printed guest output but did not exit without a keypress"
            assert child.wait() == 0
