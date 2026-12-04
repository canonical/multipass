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

"""Unit tests for AsyncSubprocess context manager."""

import asyncio
import signal
import sys
import time
from unittest.mock import AsyncMock, MagicMock, Mock, patch

import pytest

from cli.utilities.threadutils import (
    AsyncSubprocess,
    BackgroundEventLoop,
    StdoutAsyncSubprocess,
    SilentAsyncSubprocess,
    _WinJobObject,
)


def _assert_graceful_terminate(proc):
    if sys.platform == "win32":
        proc.send_signal.assert_called_once_with(signal.CTRL_BREAK_EVENT)
        proc.terminate.assert_not_called()
    else:
        proc.terminate.assert_called_once_with()


@pytest.fixture
def mock_process(monkeypatch):
    monkeypatch.setattr(AsyncSubprocess, "_attach_job", lambda self, proc: None)
    proc = MagicMock(spec=asyncio.subprocess.Process)
    proc.returncode = None
    proc.communicate = AsyncMock(return_value=(None, None))
    return proc


class TestAsyncSubprocess:
    """Test AsyncSubprocess context manager with cancellation handling."""

    @pytest.mark.asyncio
    @pytest.mark.parametrize("exit_code", [0, 42])
    async def test_normal_enter_exit(self, exit_code):
        """A process that finishes before context exit should retain its exit code."""
        async with AsyncSubprocess(
            sys.executable,
            "-c",
            f"import sys; sys.stdin.buffer.read(); sys.exit({exit_code})",
            stdin=asyncio.subprocess.PIPE,
        ) as proc:
            assert isinstance(proc, asyncio.subprocess.Process)
            assert proc.returncode is None
            await asyncio.wait_for(proc.communicate(input=b""), timeout=5)

        assert proc.returncode == exit_code

    @pytest.mark.asyncio
    @pytest.mark.parametrize("terminate_times_out", [False, True])
    async def test_cancellation_during_enter(self, mock_process, terminate_times_out):
        """Mid-spawn cancellation should await the process handle and clean it up."""
        spawn_started = asyncio.Event()
        finish_spawn = asyncio.Event()
        context = AsyncSubprocess("mock")
        if terminate_times_out:
            mock_process.communicate.side_effect = [
                asyncio.TimeoutError,
                asyncio.TimeoutError,  # Another process still holds a pipe open after kill.
            ]

        async def spawn(*args, **kwargs):
            spawn_started.set()
            await finish_spawn.wait()
            return mock_process

        with patch(
            "cli.utilities.threadutils.asyncio.create_subprocess_exec",
            side_effect=spawn,
        ):
            task = asyncio.create_task(context.__aenter__())
            await asyncio.wait_for(spawn_started.wait(), timeout=1)
            task.cancel()
            await asyncio.sleep(0)
            finish_spawn.set()

            with pytest.raises(asyncio.CancelledError):
                await asyncio.wait_for(task, timeout=1)

        assert context.proc is mock_process
        _assert_graceful_terminate(mock_process)
        if terminate_times_out:
            mock_process.kill.assert_called_once_with()
            assert mock_process.communicate.await_count == 2
        else:
            mock_process.kill.assert_not_called()
            mock_process.communicate.assert_awaited_once_with()

    @pytest.mark.asyncio
    async def test_cancellation_during_exit(self, mock_process):
        """Cancellation while exiting should still drain the process."""
        communicating = asyncio.Event()
        context = AsyncSubprocess("mock")
        context.proc = mock_process

        async def communicate():
            if mock_process.communicate.await_count == 1:
                communicating.set()
                await asyncio.Future()
            return None, None

        mock_process.communicate.side_effect = communicate
        task = asyncio.create_task(context.__aexit__(None, None, None))
        await asyncio.wait_for(communicating.wait(), timeout=1)
        task.cancel()

        with pytest.raises(asyncio.CancelledError):
            await asyncio.wait_for(task, timeout=1)

        assert context.proc is None
        _assert_graceful_terminate(mock_process)
        mock_process.kill.assert_not_called()
        assert mock_process.communicate.await_count == 2

    @pytest.mark.asyncio
    async def test_cancellation_during_exit_kills_stubborn_process(self, mock_process):
        """Cancellation while exiting should kill a stubborn child instead of hanging."""
        communicating = asyncio.Event()
        context = AsyncSubprocess("mock")
        context.proc = mock_process

        async def communicate():
            if mock_process.communicate.await_count == 1:
                communicating.set()
                await asyncio.Future()
            if mock_process.communicate.await_count == 2:
                raise asyncio.TimeoutError
            return None, None

        mock_process.communicate.side_effect = communicate
        task = asyncio.create_task(context.__aexit__(None, None, None))
        await asyncio.wait_for(communicating.wait(), timeout=1)
        task.cancel()

        with pytest.raises(asyncio.CancelledError):
            await asyncio.wait_for(task, timeout=1)

        assert context.proc is None
        _assert_graceful_terminate(mock_process)
        mock_process.kill.assert_called_once_with()

    @pytest.mark.asyncio
    async def test_cancellation_during_body(self, mock_process):
        """Cancellation in the context body should propagate after cleanup."""
        entered = asyncio.Event()
        context = AsyncSubprocess("mock")

        async def run():
            async with context:
                entered.set()
                await asyncio.Future()

        with patch(
            "cli.utilities.threadutils.asyncio.create_subprocess_exec",
            return_value=mock_process,
        ):
            task = asyncio.create_task(run())
            await asyncio.wait_for(entered.wait(), timeout=1)
            task.cancel()

            with pytest.raises(asyncio.CancelledError):
                await asyncio.wait_for(task, timeout=1)

        assert context.proc is None
        _assert_graceful_terminate(mock_process)
        assert mock_process.communicate.await_count == 2

    @pytest.mark.asyncio
    async def test_long_running_process_terminated_on_exit(self):
        """Long-running process should be terminated on context exit."""
        async with AsyncSubprocess(
            sys.executable, "-c", "import time; time.sleep(3600)"
        ) as proc:
            assert proc.returncode is None
            start = time.monotonic()

        assert time.monotonic() - start < 5
        assert proc.returncode is not None and proc.returncode != 0

    @pytest.mark.asyncio
    async def test_process_killed_after_terminate_timeout(self):
        """Process should be killed if terminate times out."""
        wait_for = asyncio.wait_for
        calls = 0

        async def expire_terminate(awaitable, timeout):
            nonlocal calls
            calls += 1
            if calls == 1:
                assert timeout == 5
                return await wait_for(awaitable, timeout=0)
            return await wait_for(awaitable, timeout=timeout)

        with patch(
            "cli.utilities.threadutils.asyncio.wait_for",
            side_effect=expire_terminate,
        ) as timeout:
            async with AsyncSubprocess(
                sys.executable, "-c", "import time; time.sleep(3600)"
            ) as proc:
                # Ignore termination without a platform-specific signal handler.
                proc.send_signal = Mock()
                proc.terminate = Mock()
                proc.kill = Mock(wraps=proc.kill)
                start = time.monotonic()

        assert time.monotonic() - start < 5
        assert timeout.await_count == 2
        _assert_graceful_terminate(proc)
        proc.kill.assert_called_once_with()
        assert proc.returncode is not None and proc.returncode != 0


class TestStdoutAsyncSubprocess:
    """Test StdoutAsyncSubprocess captures stdout."""

    @pytest.mark.asyncio
    async def test_captures_stdout(self):
        """StdoutAsyncSubprocess should capture stdout."""
        async with StdoutAsyncSubprocess(
            sys.executable, "-c", "print('hello', end='')"
        ) as proc:
            stdout, stderr = await proc.communicate()
            assert stdout == b"hello"
            assert stderr is None
            assert proc.returncode == 0

    @pytest.mark.asyncio
    async def test_stderr_redirected_to_stdout(self):
        """Stderr should be redirected to stdout."""
        async with StdoutAsyncSubprocess(
            sys.executable,
            "-c",
            "import sys; print('out', flush=True); print('err', file=sys.stderr)",
        ) as proc:
            stdout, stderr = await proc.communicate()
            assert stdout.replace(b"\r", b"") == b"out\nerr\n"
            assert stderr is None
            assert proc.returncode == 0


class TestSilentAsyncSubprocess:
    """Test SilentAsyncSubprocess suppresses output."""

    @pytest.mark.asyncio
    async def test_suppresses_all_output(self):
        """SilentAsyncSubprocess should suppress all output."""
        async with SilentAsyncSubprocess(sys.executable, "-c", "print('hello')") as proc:
            stdout, stderr = await proc.communicate()
            assert stdout is None
            assert stderr is None
            assert proc.returncode == 0

    @pytest.mark.asyncio
    async def test_stderr_suppressed(self):
        """Stderr should be suppressed."""
        async with SilentAsyncSubprocess(
            sys.executable, "-c", "import sys; print('err', file=sys.stderr)"
        ) as proc:
            stdout, stderr = await proc.communicate()
            assert stdout is None
            assert stderr is None
            assert proc.returncode == 0


def _win_pid_alive(pid: int) -> bool:
    import ctypes
    import ctypes.wintypes as wt

    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
    k32.OpenProcess.restype = wt.HANDLE
    k32.GetExitCodeProcess.argtypes = [wt.HANDLE, ctypes.POINTER(wt.DWORD)]
    k32.GetExitCodeProcess.restype = wt.BOOL
    k32.CloseHandle.argtypes = [wt.HANDLE]
    k32.CloseHandle.restype = wt.BOOL

    handle = k32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not handle:
        return False
    try:
        code = wt.DWORD()
        if not k32.GetExitCodeProcess(handle, ctypes.byref(code)):
            return False
        return code.value == 259  # STILL_ACTIVE
    finally:
        k32.CloseHandle(handle)


async def _assert_all_pids_dead(pids, timeout: float = 3.0):
    deadline = time.monotonic() + timeout
    remaining = list(pids)
    while remaining and time.monotonic() < deadline:
        remaining = [pid for pid in remaining if _win_pid_alive(pid)]
        if remaining:
            await asyncio.sleep(0.05)
    assert not remaining, f"Process(es) survived termination: {remaining}"


@pytest.mark.skipif(sys.platform != "win32", reason="Windows-only termination torture tests")
class TestWindowsProcessTerminationTorture:
    """Torture tests for Windows CTRL_BREAK_EVENT, Job Objects, and cancellation."""

    @staticmethod
    def _py() -> str:
        # Use the real interpreter binary rather than a venv trampoline shim so
        # the spawned process is directly assigned to the Job Object.
        return getattr(sys, "_base_executable", sys.executable)

    @pytest.mark.asyncio
    async def test_job_assignment_failure_reaps_child_before_it_runs(self, tmp_path):
        ran = tmp_path / "ran"
        script = f"from pathlib import Path; Path({str(ran)!r}).touch()"
        ctx = AsyncSubprocess(self._py(), "-c", script)
        with patch.object(_WinJobObject, "assign", return_value=False) as assign:
            with pytest.raises(RuntimeError, match="assign suspended process"):
                async with ctx:
                    pytest.fail("uncontained child was allowed to run")
        await _assert_all_pids_dead([assign.call_args.args[0]])
        assert not ran.exists()

    @pytest.mark.asyncio
    async def test_graceful_ctrl_break_runs_cleanup_handler(self, tmp_path):
        """Child handling SIGBREAK should run cleanup and exit cleanly without kill()."""
        marker = tmp_path / "cleaned_up.txt"
        script = (
            "import signal, sys, time\n"
            f"marker = {str(marker)!r}\n"
            "def on_break(signum, frame):\n"
            "    with open(marker, 'w') as f:\n"
            "        f.write('ok')\n"
            "    sys.exit(7)\n"
            "signal.signal(signal.SIGBREAK, on_break)\n"
            "print('ready', flush=True)\n"
            "while True:\n"
            "    time.sleep(0.1)\n"
        )
        async with AsyncSubprocess(
            self._py(), "-c", script, stdout=asyncio.subprocess.PIPE
        ) as proc:
            line = await asyncio.wait_for(proc.stdout.readline(), timeout=5)
            assert line.strip() == b"ready"
            proc.kill = Mock(wraps=proc.kill)

        assert proc.returncode == 7
        assert marker.read_text() == "ok"
        proc.kill.assert_not_called()

    @pytest.mark.asyncio
    async def test_sigbreak_ignored_falls_back_to_kill_and_job_kills_grandchild(self):
        """Child ignoring SIGBREAK with a grandchild holding stdout must both die."""
        script = (
            "import signal, subprocess, sys, time\n"
            "signal.signal(signal.SIGBREAK, signal.SIG_IGN)\n"
            "sys.stdin.readline()\n"
            "gc = subprocess.Popen([\n"
            "    sys.executable, '-c',\n"
            "    'import signal, time; signal.signal(signal.SIGBREAK, signal.SIG_IGN); time.sleep(60)'\n"
            "])\n"
            "print(gc.pid, flush=True)\n"
            "while True:\n"
            "    time.sleep(0.1)\n"
        )
        t0 = time.monotonic()
        async with AsyncSubprocess(
            self._py(),
            "-c",
            script,
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
        ) as proc:
            proc.stdin.write(b"go\n")
            await proc.stdin.drain()
            gc_pid = int((await asyncio.wait_for(proc.stdout.readline(), timeout=5)).strip())
            child_pid = proc.pid

        elapsed = time.monotonic() - t0
        assert elapsed < 10, f"Teardown took too long: {elapsed:.2f}s"
        await _assert_all_pids_dead([child_pid, gc_pid])

    @pytest.mark.asyncio
    async def test_deep_process_tree_killed_by_job_object(self):
        """A 3-level tree (child -> grandchild -> great-grandchild) must all die."""
        ggc_code = "import signal, time; signal.signal(signal.SIGBREAK, signal.SIG_IGN); time.sleep(60)"
        gc_code = (
            "import signal, subprocess, sys, time; "
            "signal.signal(signal.SIGBREAK, signal.SIG_IGN); "
            f"ggc = subprocess.Popen([sys.executable, '-c', {ggc_code!r}]); "
            "print(ggc.pid, flush=True); "
            "time.sleep(60)"
        )
        script = (
            "import signal, subprocess, sys, time\n"
            "signal.signal(signal.SIGBREAK, signal.SIG_IGN)\n"
            f"gc = subprocess.Popen([sys.executable, '-c', {gc_code!r}], stdout=subprocess.PIPE)\n"
            "ggc_pid = int(gc.stdout.readline().strip())\n"
            "print(f'{gc.pid} {ggc_pid}', flush=True)\n"
            "time.sleep(60)\n"
        )
        # Delay returning the process handle, not the child. Without suspended
        # creation the child can launch descendants before job assignment.
        spawn = asyncio.create_subprocess_exec

        async def late_handle(*args, **kwargs):
            proc = await spawn(*args, **kwargs)
            await asyncio.sleep(0.5)
            return proc

        with patch("asyncio.create_subprocess_exec", side_effect=late_handle):
            async with AsyncSubprocess(
                self._py(), "-c", script, stdout=asyncio.subprocess.PIPE,
            ) as proc:
                gc_pid, ggc_pid = map(
                    int, (await asyncio.wait_for(proc.stdout.readline(), timeout=5)).split()
                )
                child_pid = proc.pid

        await _assert_all_pids_dead([child_pid, gc_pid, ggc_pid])

    @pytest.mark.asyncio
    async def test_fanout_grandchildren_holding_stdout_all_killed(self):
        """Multiple grandchildren inheriting stdout pipe must all be killed without hanging."""
        script = (
            "import signal, subprocess, sys, time\n"
            "signal.signal(signal.SIGBREAK, signal.SIG_IGN)\n"
            "sys.stdin.readline()\n"
            "pids = []\n"
            "for _ in range(5):\n"
            "    p = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
            "    pids.append(str(p.pid))\n"
            "print(' '.join(pids), flush=True)\n"
            "time.sleep(60)\n"
        )
        async with AsyncSubprocess(
            self._py(),
            "-c",
            script,
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
        ) as proc:
            proc.stdin.write(b"go\n")
            await proc.stdin.drain()
            gc_pids = [
                int(x)
                for x in (await asyncio.wait_for(proc.stdout.readline(), timeout=5)).split()
            ]
            assert len(gc_pids) == 5
            child_pid = proc.pid

        await _assert_all_pids_dead([child_pid, *gc_pids])

    @pytest.mark.asyncio
    async def test_task_cancellation_kills_stubborn_child_and_grandchild(self):
        """Cancelling a task mid-run must kill a SIGBREAK-ignoring child and grandchild."""
        ready = asyncio.Event()
        pids = []
        script = (
            "import signal, subprocess, sys, time\n"
            "signal.signal(signal.SIGBREAK, signal.SIG_IGN)\n"
            "sys.stdin.readline()\n"
            "gc = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
            "print(gc.pid, flush=True)\n"
            "time.sleep(60)\n"
        )

        async def runner():
            async with AsyncSubprocess(
                self._py(),
                "-c",
                script,
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,
            ) as proc:
                proc.stdin.write(b"go\n")
                await proc.stdin.drain()
                gc_pid = int((await asyncio.wait_for(proc.stdout.readline(), timeout=5)).strip())
                pids.extend([proc.pid, gc_pid])
                ready.set()
                await proc.communicate()

        task = asyncio.create_task(runner())
        await asyncio.wait_for(ready.wait(), timeout=5)
        task.cancel()

        with pytest.raises(asyncio.CancelledError):
            await asyncio.wait_for(task, timeout=10)

        await _assert_all_pids_dead(pids)

    def test_background_event_loop_shutdown_kills_stubborn_tree(self):
        """BackgroundEventLoop.shutdown() must unwind and kill child+grandchild cleanly."""
        pids = []
        ready = __import__("threading").Event()
        script = (
            "import signal, subprocess, sys, time\n"
            "signal.signal(signal.SIGBREAK, signal.SIG_IGN)\n"
            "sys.stdin.readline()\n"
            "gc = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
            "print(gc.pid, flush=True)\n"
            "time.sleep(60)\n"
        )

        async def worker():
            async with AsyncSubprocess(
                self._py(),
                "-c",
                script,
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,
            ) as proc:
                proc.stdin.write(b"go\n")
                await proc.stdin.drain()
                gc_pid = int((await asyncio.wait_for(proc.stdout.readline(), timeout=5)).strip())
                pids.extend([proc.pid, gc_pid])
                ready.set()
                await proc.communicate()

        loop = BackgroundEventLoop()
        loop.start()
        loop.run(worker())
        assert ready.wait(timeout=5)

        t0 = time.monotonic()
        loop.shutdown()
        assert time.monotonic() - t0 < 12
        assert not loop.thread.is_alive()

        asyncio.run(_assert_all_pids_dead(pids))

    @pytest.mark.asyncio
    async def test_already_exited_child_closes_job_cleanly(self):
        """Fast-exiting child should not raise and must release its Job Object handle."""
        ctx = AsyncSubprocess(self._py(), "-c", "pass")
        async with ctx as proc:
            await asyncio.wait_for(proc.wait(), timeout=5)
            assert proc.returncode == 0

        assert ctx._job is None

    def test_job_object_close_is_idempotent_and_kills_assigned_tree(self):
        """Direct _WinJobObject.close() (simulating crash) kills child+grandchild and is idempotent."""
        import subprocess

        script = (
            "import subprocess, sys, time\n"
            "sys.stdin.readline()\n"
            "gc = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
            "print(gc.pid, flush=True)\n"
            "time.sleep(60)\n"
        )
        p = subprocess.Popen(
            [self._py(), "-c", script],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        job = _WinJobObject()
        try:
            assert job.assign(p.pid)
            p.stdin.write("go\n")
            p.stdin.flush()
            gc_pid = int(p.stdout.readline().strip())
        finally:
            job.close()
            job.close()  # idempotent

        p.wait(timeout=5)
        asyncio.run(_assert_all_pids_dead([p.pid, gc_pid]))

    @pytest.mark.asyncio
    async def test_concurrent_spawn_and_cancel_churn_leaves_no_orphans(self):
        """10 concurrent AsyncSubprocess tasks cancelled together must leak zero processes."""
        pids = []
        ready_events = [asyncio.Event() for _ in range(10)]
        script = (
            "import subprocess, sys, time\n"
            "sys.stdin.readline()\n"
            "gc = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
            "print(gc.pid, flush=True)\n"
            "time.sleep(60)\n"
        )

        async def worker(ev):
            async with AsyncSubprocess(
                self._py(),
                "-c",
                script,
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,
            ) as proc:
                proc.stdin.write(b"go\n")
                await proc.stdin.drain()
                gc_pid = int((await asyncio.wait_for(proc.stdout.readline(), timeout=5)).strip())
                pids.extend([proc.pid, gc_pid])
                ev.set()
                await proc.communicate()

        tasks = [asyncio.create_task(worker(ev)) for ev in ready_events]
        await asyncio.wait_for(asyncio.gather(*(ev.wait() for ev in ready_events)), timeout=10)

        for t in tasks:
            t.cancel()
        results = await asyncio.wait_for(
            asyncio.gather(*tasks, return_exceptions=True), timeout=15
        )
        assert all(isinstance(r, asyncio.CancelledError) for r in results)
        assert len(pids) == 20
        await _assert_all_pids_dead(pids)
