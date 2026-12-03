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

"""Multipass command line tests for `multipass exec`."""

import hashlib
import os
import subprocess

import pytest

from cli.multipass import exec, get_multipass_env, get_multipass_path


@pytest.mark.exec
@pytest.mark.usefixtures("multipassd")
class TestExec:
    """CLI VM exec tests."""

    def test_exec_propagates_command_exit_code(self, instance):
        """Check if exec propagates exit code of the command executed in the VM"""
        assert exec(instance, "exit", "33").exitstatus == 33

    def test_exec_piped_stdin_small_payload(self, instance):
        """Piped STDIN bytes and EOF are forwarded to the remote command."""
        payload = b"hello from piped stdin\nline two\n"
        res = subprocess.run(
            [get_multipass_path(), "exec", instance, "--", "cat"],
            input=payload,
            env=get_multipass_env(),
            capture_output=True,
            timeout=60,
            check=True,
        )
        assert res.stdout == payload

    def test_exec_piped_stdin_large_binary_eof(self, instance):
        """Multi-megabyte binary STDIN completes without truncation, corruption, or deadlock."""
        payload = os.urandom(2 * 1024 * 1024)
        expected_sha256 = hashlib.sha256(payload).hexdigest()

        res = subprocess.run(
            [get_multipass_path(), "exec", instance, "--", "sha256sum"],
            input=payload,
            env=get_multipass_env(),
            capture_output=True,
            timeout=120,
            check=True,
        )
        actual_sha256 = res.stdout.decode("utf-8").strip().split()[0]
        assert actual_sha256 == expected_sha256

    def test_exec_remote_exits_while_stdin_pipe_open(self, instance):
        """Remote exit cancels a blocked STDIN pipe read without hanging multipass."""
        proc = subprocess.Popen(
            [get_multipass_path(), "exec", instance, "--", "echo", "done"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=get_multipass_env(),
        )
        try:
            assert proc.wait(timeout=30) == 0
            assert proc.stdout is not None
            assert b"done" in proc.stdout.read()
        finally:
            if proc.stdin:
                proc.stdin.close()
            if proc.stdout:
                proc.stdout.close()
            if proc.stderr:
                proc.stderr.close()
            if proc.poll() is None:
                proc.kill()
                proc.wait()
