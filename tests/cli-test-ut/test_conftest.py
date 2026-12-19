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

"""Unit tests for fixtures and hooks in cli.conftest."""

import os
import re
import subprocess
import sys
import textwrap
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, call

import pytest

from cli import conftest
from cli.multipass import TestCaseFailure


class TestSessionFailureAbortsSession:
    """TestSessionFailure from any test phase must stop the session."""

    @staticmethod
    def _report(exc):
        def phase():
            if exc is not None:
                raise exc

        item = SimpleNamespace(session=SimpleNamespace(shouldfail=False))
        conftest.pytest_runtest_makereport(item, pytest.CallInfo.from_call(phase, "call"))
        return item.session.shouldfail

    @pytest.mark.parametrize(
        "exc", [None, TestCaseFailure("case"), RuntimeError("other")]
    )
    def test_other_outcomes_leave_session_running(self, exc):
        assert self._report(exc) is False

    def test_pytest_stops_after_session_failure(self, tmp_path):
        (tmp_path / "conftest.py").write_text(
            "from cli.conftest import pytest_runtest_makereport  # noqa: F401\n"
        )
        (tmp_path / "test_abort.py").write_text(
            textwrap.dedent(
                """\
                from cli.multipass import TestSessionFailure

                def test_first():
                    raise TestSessionFailure("daemon is gone")

                def test_second():
                    pass
                """
            )
        )
        tests_dir = str(Path(__file__).resolve().parent.parent)
        env = {**os.environ, "PYTHONPATH": os.pathsep.join(
            p for p in (tests_dir, os.environ.get("PYTHONPATH")) if p
        )}

        result = subprocess.run(
            [sys.executable, "-m", "pytest", "test_abort.py", "-p", "no:cacheprovider",
             "-o", "addopts=", "-rA"],
            cwd=tmp_path,
            capture_output=True,
            text=True,
            env=env,
            timeout=60,
            check=False,
        )

        output = result.stdout + result.stderr
        assert "test_abort.py::test_first" in output, output
        assert "test_second" not in output, output
        assert re.search(r"\b1 failed in\b", output), output
        assert " passed" not in output, output
        assert "daemon is gone" in output, output


class TestWindowsPrivilegedMounts:
    """Tests for the windows_privileged_mounts fixture."""

    def test_waits_for_restart_after_enabling(self, monkeypatch):
        monkeypatch.setattr(conftest.sys, "platform", "win32")
        mock_multipass = MagicMock(side_effect=["false\n", True])
        monkeypatch.setattr(conftest, "multipass", mock_multipass)
        mock_daemon = MagicMock()

        conftest.windows_privileged_mounts.__wrapped__(mock_daemon)

        assert mock_multipass.call_args_list == [
            call("get", "local.privileged-mounts"),
            call("set", "local.privileged-mounts=1"),
        ]
        mock_daemon.wait_for_restart.assert_called_once_with()

    def test_does_not_wait_when_already_enabled(self, monkeypatch):
        monkeypatch.setattr(conftest.sys, "platform", "win32")
        mock_multipass = MagicMock(return_value="true\n")
        monkeypatch.setattr(conftest, "multipass", mock_multipass)
        mock_daemon = MagicMock()

        conftest.windows_privileged_mounts.__wrapped__(mock_daemon)

        mock_multipass.assert_called_once_with("get", "local.privileged-mounts")
        mock_daemon.wait_for_restart.assert_not_called()

    def test_skips_when_multipassd_is_none_and_disabled(self, monkeypatch):
        monkeypatch.setattr(conftest.sys, "platform", "win32")
        mock_multipass = MagicMock(return_value="false\n")
        monkeypatch.setattr(conftest, "multipass", mock_multipass)

        with pytest.raises(pytest.skip.Exception):
            conftest.windows_privileged_mounts.__wrapped__(None)

        mock_multipass.assert_called_once_with("get", "local.privileged-mounts")

    def test_noop_on_non_windows(self, monkeypatch):
        monkeypatch.setattr(conftest.sys, "platform", "linux")
        mock_multipass = MagicMock()
        monkeypatch.setattr(conftest, "multipass", mock_multipass)
        mock_daemon = MagicMock()

        conftest.windows_privileged_mounts.__wrapped__(mock_daemon)

        mock_multipass.assert_not_called()
        mock_daemon.wait_for_restart.assert_not_called()


class TestRemoveTemporaryStorageDir:
    """Tests for remove_temporary_storage_dir()."""

    def test_removes_readonly_files(self, tmp_path, monkeypatch):
        import stat

        target = tmp_path / "storage"
        target.mkdir()
        ro_file = target / "cert.pem"
        ro_file.write_text("secret")
        os.chmod(ro_file, stat.S_IREAD)

        # POSIX can unlink read-only files; emulate Windows, which can't.
        real_unlink = os.unlink

        def windows_unlink(path, *args, dir_fd=None, **kwargs):
            mode = os.stat(path, dir_fd=dir_fd).st_mode
            if not mode & stat.S_IWRITE:
                raise PermissionError(f"read-only: {path}")
            real_unlink(path, *args, dir_fd=dir_fd, **kwargs)

        monkeypatch.setattr(os, "unlink", windows_unlink)

        conftest.remove_temporary_storage_dir(str(target))

        assert not target.exists()

    def test_retries_transient_permission_error(self, tmp_path, monkeypatch):
        import shutil
        import time

        target = tmp_path / "storage"
        target.mkdir()
        calls = {"count": 0}
        real_rmtree = shutil.rmtree

        def flaky_rmtree(path, **kwargs):
            calls["count"] += 1
            if calls["count"] < 3:
                raise PermissionError("file in use")
            real_rmtree(path, **kwargs)

        monkeypatch.setattr(shutil, "rmtree", flaky_rmtree)
        monkeypatch.setattr(time, "sleep", lambda _: None)

        conftest.remove_temporary_storage_dir(str(target), retries=5, delay=0)

        assert calls["count"] == 3
        assert not target.exists()

    def test_raises_after_exhausting_retries(self, tmp_path, monkeypatch):
        import shutil
        import time

        target = tmp_path / "storage"
        target.mkdir()
        monkeypatch.setattr(
            shutil, "rmtree", MagicMock(side_effect=PermissionError("locked"))
        )
        monkeypatch.setattr(time, "sleep", lambda _: None)

        with pytest.raises(PermissionError, match="locked"):
            conftest.remove_temporary_storage_dir(str(target), retries=3, delay=0)


class TestRemoveAllInstancesCleanup:
    """Tests for `multipass delete --all --force` during multipassd_impl startup."""

    def test_deletes_before_stop_when_active_and_after_start(self, monkeypatch):
        from unittest.mock import AsyncMock, patch
        from cli.config import cfg
        from cli.controller.multipassd_governor import MultipassdGovernor
        from governor_helpers import MockController

        ctrl = MockController(exit_code=None)
        monkeypatch.setattr(cfg, "daemon_controller", "standalone", raising=False)
        monkeypatch.setattr(cfg, "remove_all_instances", True, raising=False)
        monkeypatch.setattr(cfg, "print_daemon_output", False, raising=False)
        monkeypatch.setattr(cfg, "data_dir", "/tmp/data", raising=False)
        monkeypatch.setattr(cfg, "driver", "qemu", raising=False)
        monkeypatch.setattr(cfg, "active_governor", None, raising=False)
        monkeypatch.setattr(conftest, "make_daemon_controller", lambda _: lambda: ctrl)
        monkeypatch.setattr(conftest, "set_driver", MagicMock())
        monkeypatch.setattr(conftest, "run_in_new_interpreter", MagicMock())

        ok_result = MagicMock(__bool__=lambda self: True)
        ok_result.__enter__.return_value = ok_result
        ok_result.__exit__.return_value = False
        mock_multipass = MagicMock(return_value=ok_result)
        monkeypatch.setattr(conftest, "multipass", mock_multipass)

        with (
            patch.object(
                MultipassdGovernor,
                "_ensure_client_certs_are_created",
                new_callable=AsyncMock,
            ),
            patch.object(MultipassdGovernor, "_authenticate_client_cert"),
            patch.object(
                MultipassdGovernor,
                "wait_for_multipassd_ready",
                new_callable=AsyncMock,
                return_value=True,
            ),
            patch.object(MultipassdGovernor, "on_monitor_exit", new_callable=AsyncMock),
        ):
            with conftest.multipassd_impl():
                pass

        assert mock_multipass.call_args_list == [
            call("delete", "--all", "--force", retry=0),
            call("delete", "--all", "--force"),
        ]

    def test_falls_back_to_purge_when_force_fails(self, monkeypatch):
        fail_result = MagicMock(__bool__=lambda self: False)
        fail_result.__enter__.return_value = fail_result
        fail_result.__exit__.return_value = False

        ok_result = MagicMock(__bool__=lambda self: True)
        ok_result.__enter__.return_value = ok_result
        ok_result.__exit__.return_value = False

        mock_multipass = MagicMock(side_effect=[fail_result, ok_result])
        monkeypatch.setattr(conftest, "multipass", mock_multipass)

        result = conftest._delete_all_instances(retry=0)

        assert result is ok_result
        assert mock_multipass.call_args_list == [
            call("delete", "--all", "--force", retry=0),
            call("delete", "--all", "--purge", retry=0),
        ]


class TestEnsureSudoAuthWindows:
    """Tests for Windows gsudo cache setup in ensure_sudo_auth."""

    def test_starts_and_stops_gsudo_cache_without_direct_or_unix_flags(self, monkeypatch):
        import json

        monkeypatch.setattr(conftest.sys, "platform", "win32")
        monkeypatch.setattr(conftest, "get_sudo_tool", lambda: ["C:\\gsudo.exe", "--direct"])
        monkeypatch.setattr(conftest.os, "getpid", lambda: 4242)

        calls = []

        def fake_run(cmd, **kwargs):
            calls.append(cmd)
            if cmd[1:] == ["status", "--json"]:
                return SimpleNamespace(
                    returncode=0,
                    stdout=json.dumps({"IsElevated": False, "CacheAvailable": False}),
                    stderr="",
                )
            return SimpleNamespace(returncode=0, stdout="", stderr="")

        monkeypatch.setattr(conftest.subprocess, "run", fake_run)

        gen = conftest.ensure_sudo_auth.__wrapped__()
        next(gen)
        with pytest.raises(StopIteration):
            next(gen)

        assert calls == [
            ["C:\\gsudo.exe", "status", "--json"],
            ["C:\\gsudo.exe", "cache", "on", "-p", "4242", "-d", "-1"],
            ["C:\\gsudo.exe", "cache", "off", "-p", "4242"],
        ]

    def test_skips_cache_when_already_elevated(self, monkeypatch):
        import json

        monkeypatch.setattr(conftest.sys, "platform", "win32")
        monkeypatch.setattr(conftest, "get_sudo_tool", lambda: ["C:\\gsudo.exe", "--direct"])

        calls = []

        def fake_run(cmd, **kwargs):
            calls.append(cmd)
            return SimpleNamespace(
                returncode=0,
                stdout=json.dumps({"IsElevated": True, "CacheAvailable": False}),
                stderr="",
            )

        monkeypatch.setattr(conftest.subprocess, "run", fake_run)

        gen = conftest.ensure_sudo_auth.__wrapped__()
        next(gen)
        with pytest.raises(StopIteration):
            next(gen)

        assert calls == [["C:\\gsudo.exe", "status", "--json"]]

    def test_fails_when_cache_on_fails(self, monkeypatch):
        import json

        monkeypatch.setattr(conftest.sys, "platform", "win32")
        monkeypatch.setattr(conftest, "get_sudo_tool", lambda: ["C:\\gsudo.exe", "--direct"])
        monkeypatch.setattr(conftest.os, "getpid", lambda: 4242)

        def fake_run(cmd, **kwargs):
            if cmd[1:] == ["status", "--json"]:
                return SimpleNamespace(
                    returncode=0,
                    stdout=json.dumps({"IsElevated": False, "CacheAvailable": False}),
                    stderr="",
                )
            return SimpleNamespace(returncode=1, stdout="", stderr="UAC cancelled")

        monkeypatch.setattr(conftest.subprocess, "run", fake_run)

        gen = conftest.ensure_sudo_auth.__wrapped__()
        with pytest.raises(pytest.fail.Exception, match="UAC cancelled"):
            next(gen)
