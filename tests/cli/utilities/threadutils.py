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

import ctypes
import signal
import subprocess
import sys
import threading
import asyncio
import time
from concurrent.futures import Future
from typing import Callable, Any
from contextlib import suppress

if sys.platform == "win32":
    import win32api
    import win32con
    import win32process


class _WinJobObject:
    """Windows Job Object configured with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE.

    Assigning a child process to this job ensures that closing the job handle
    (on timeout/kill or if the parent crashes) terminates the child and all of
    its descendants at the kernel level.
    """

    _EXTENDED_LIMIT_INFO = 9
    _KILL_ON_JOB_CLOSE = 0x2000
    _PROCESS_SET_QUOTA = 0x0100
    _PROCESS_TERMINATE = 0x0001

    def __init__(self) -> None:
        self._handle = None
        if sys.platform != "win32":
            return

        import ctypes.wintypes as wt

        class _IoCounters(ctypes.Structure):
            _fields_ = [
                ("ReadOperationCount", ctypes.c_uint64),
                ("WriteOperationCount", ctypes.c_uint64),
                ("OtherOperationCount", ctypes.c_uint64),
                ("ReadTransferCount", ctypes.c_uint64),
                ("WriteTransferCount", ctypes.c_uint64),
                ("OtherTransferCount", ctypes.c_uint64),
            ]

        class _BasicLimitInfo(ctypes.Structure):
            _fields_ = [
                ("PerProcessUserTimeLimit", ctypes.c_int64),
                ("PerJobUserTimeLimit", ctypes.c_int64),
                ("LimitFlags", wt.DWORD),
                ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t),
                ("ActiveProcessLimit", wt.DWORD),
                ("Affinity", ctypes.c_size_t),
                ("PriorityClass", wt.DWORD),
                ("SchedulingClass", wt.DWORD),
            ]

        class _ExtendedLimitInfo(ctypes.Structure):
            _fields_ = [
                ("BasicLimitInformation", _BasicLimitInfo),
                ("IoInfo", _IoCounters),
                ("ProcessMemoryLimit", ctypes.c_size_t),
                ("JobMemoryLimit", ctypes.c_size_t),
                ("PeakProcessMemoryUsed", ctypes.c_size_t),
                ("PeakJobMemoryUsed", ctypes.c_size_t),
            ]

        k32 = ctypes.WinDLL("kernel32", use_last_error=True)
        k32.CreateJobObjectW.argtypes = [wt.LPVOID, wt.LPCWSTR]
        k32.CreateJobObjectW.restype = wt.HANDLE
        k32.SetInformationJobObject.argtypes = [
            wt.HANDLE,
            ctypes.c_int,
            wt.LPVOID,
            wt.DWORD,
        ]
        k32.SetInformationJobObject.restype = wt.BOOL
        k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
        k32.OpenProcess.restype = wt.HANDLE
        k32.AssignProcessToJobObject.argtypes = [wt.HANDLE, wt.HANDLE]
        k32.AssignProcessToJobObject.restype = wt.BOOL
        k32.CloseHandle.argtypes = [wt.HANDLE]
        k32.CloseHandle.restype = wt.BOOL
        self._k32 = k32

        job = k32.CreateJobObjectW(None, None)
        if not job:
            return
        info = _ExtendedLimitInfo()
        info.BasicLimitInformation.LimitFlags = self._KILL_ON_JOB_CLOSE
        if not k32.SetInformationJobObject(
            job, self._EXTENDED_LIMIT_INFO, ctypes.byref(info), ctypes.sizeof(info)
        ):
            k32.CloseHandle(job)
            return
        self._handle = job

    def assign(self, pid: int) -> bool:
        if not self._handle or not isinstance(pid, int) or pid <= 0:
            return False
        hproc = self._k32.OpenProcess(
            self._PROCESS_SET_QUOTA | self._PROCESS_TERMINATE, False, pid
        )
        if not hproc:
            return False
        try:
            return bool(self._k32.AssignProcessToJobObject(self._handle, hproc))
        finally:
            self._k32.CloseHandle(hproc)

    def close(self) -> None:
        if self._handle:
            handle, self._handle = self._handle, None
            self._k32.CloseHandle(handle)

    def resume_primary_thread(self, pid):
        # asyncio exposes the PID, but subprocess closes CreateProcess's primary
        # thread handle. A CREATE_SUSPENDED child has not run any user code yet.
        import ctypes.wintypes as wt

        class ThreadEntry(ctypes.Structure):
            _fields_ = [
                ("size", wt.DWORD), ("usage", wt.DWORD), ("tid", wt.DWORD),
                ("pid", wt.DWORD), ("base_priority", wt.LONG),
                ("delta_priority", wt.LONG), ("flags", wt.DWORD),
            ]

        k32 = self._k32
        k32.CreateToolhelp32Snapshot.argtypes = [wt.DWORD, wt.DWORD]
        k32.CreateToolhelp32Snapshot.restype = wt.HANDLE
        snapshot = k32.CreateToolhelp32Snapshot(4, 0)  # TH32CS_SNAPTHREAD
        if snapshot == wt.HANDLE(-1).value:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            entry = ThreadEntry(size=ctypes.sizeof(ThreadEntry))
            for fn in (k32.Thread32First, k32.Thread32Next):
                fn.argtypes = [wt.HANDLE, ctypes.POINTER(ThreadEntry)]
                fn.restype = wt.BOOL
            found = k32.Thread32First(snapshot, ctypes.byref(entry))
            while found:
                if entry.pid == pid:
                    thread = win32api.OpenThread(win32con.THREAD_SUSPEND_RESUME, False, entry.tid)
                    try:
                        win32process.ResumeThread(thread)
                    finally:
                        thread.Close()
                    return
                entry.size = ctypes.sizeof(ThreadEntry)
                found = k32.Thread32Next(snapshot, ctypes.byref(entry))
            raise RuntimeError(f"No primary thread found for suspended process {pid}")
        finally:
            k32.CloseHandle(snapshot)


class BackgroundEventLoop:
    def __init__(self, name: str = "background-event-loop"):
        self.loop = asyncio.new_event_loop()
        # self.loop.set_debug(True)
        self.thread = threading.Thread(target=self._run_loop, name=name, daemon=True)
        self._started = False
        self._stopped = False
        self._stop_requested = False

    # ---- context manager ----
    def __enter__(self) -> "BackgroundEventLoop":
        self.start()
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.shutdown()

    # ---- lifecycle ----
    def start(self) -> None:
        if self._started:
            return
        self._started = True
        self.thread.start()

    def _run_loop(self) -> None:
        self.loop.run_forever()

    def shutdown(self) -> None:
        if self._stopped:
            return
        interrupt = None

        def wait_until(done, timeout):
            nonlocal interrupt
            deadline = time.monotonic() + timeout
            while not done() and time.monotonic() < deadline:
                try:
                    time.sleep(0.05)
                except KeyboardInterrupt as exc:
                    # Remember Ctrl-C without cancelling the worker's cleanup.
                    interrupt = exc
            return done()

        try:
            if not self._stop_requested and self.thread.is_alive():
                drain = self.run(self.drain_loop_until(30))
                try:
                    if not wait_until(drain.done, 35):
                        raise TimeoutError("Background event loop did not finish draining")
                    drain.result()
                finally:
                    self._stop_requested = True
                    self.loop.call_soon_threadsafe(self.loop.stop)
        finally:
            try:
                if not wait_until(lambda: not self.thread.is_alive(), 5):
                    raise TimeoutError("Background event loop thread did not stop")
                self.loop.close()
                self.loop = None
                self._stopped = True
            finally:
                if interrupt is not None:
                    raise interrupt

    # ---- submission helpers ----
    def run(self, coro) -> Future:
        """Submit a coroutine to the background loop; returns concurrent.futures.Future."""
        try:
            return asyncio.run_coroutine_threadsafe(coro, self.loop)
        except Exception:
            with suppress(Exception):
                coro.close()
            raise

    def run_fn(self, fn: Callable[[], None]) -> None:
        """Schedule a plain callable on the loop thread."""

        self.loop.call_soon_threadsafe(fn)

    async def drain_loop_until(self, timeout: float = 5.0):
        """Cancel and await tasks until none remain or timeout reached.
        Ensure a graceful shutdown for all the tasks scheduled.
        """

        deadline = time.monotonic() + timeout
        seen: set[asyncio.Task] = set()

        while True:
            # All tasks except *this* one
            current = {
                t
                for t in asyncio.all_tasks(self.loop)
                if t is not asyncio.current_task()
            }
            # Tasks we haven't handled yet
            new = [t for t in current if t not in seen]

            if not new:
                break  # No new tasks left

            # Cancel the newcomers
            for t in new:
                if not t.done():
                    t.cancel()

            # Await their completion, bounded by remaining time
            try:
                await asyncio.wait_for(
                    asyncio.gather(*new, return_exceptions=True),
                    timeout=max(0.0, deadline - time.monotonic()),
                )
            except asyncio.TimeoutError:
                # Still stuck tasks — optional debug output
                for t in new:
                    if not t.done():
                        t.print_stack()
                break

            seen.update(new)

            # Stop if we've hit the deadline
            if time.monotonic() >= deadline:
                break


class AsyncSubprocess:
    """Context manager for subprocess with guaranteed cleanup."""

    def __init__(self, *args, **kwargs):
        self.args = args
        self.proc = None
        self._job = None
        self.kwargs = self._default_kwargs()
        self.kwargs.update(kwargs)
        if sys.platform == "win32":
            self.kwargs["creationflags"] = (
                self.kwargs.get("creationflags", 0)
                | subprocess.CREATE_NEW_PROCESS_GROUP | win32con.CREATE_SUSPENDED
            )

    def _default_kwargs(self) -> dict:
        return {}

    def _attach_job(self, proc) -> None:
        if sys.platform != "win32":
            return
        job = _WinJobObject()
        try:
            if not job.assign(proc.pid):
                raise RuntimeError(f"Could not assign suspended process {proc.pid} to a job")
            job.resume_primary_thread(proc.pid)
        except BaseException:
            job.close()
            raise
        self._job = job

    def _close_job(self) -> None:
        if self._job is not None:
            job, self._job = self._job, None
            job.close()

    @staticmethod
    def _terminate_gracefully(proc) -> None:
        """Ask the process to exit gracefully before resorting to kill().

        On Windows, `proc.terminate()` is `TerminateProcess()` (hard kill),
        which kills wrappers like `gsudo` before they can forward termination
        to their elevated child. Sending `CTRL_BREAK_EVENT` to the child's
        dedicated process group lets `gsudo` cleanly stop its elevated child.
        """
        with suppress(ProcessLookupError):
            if sys.platform == "win32":
                try:
                    proc.send_signal(signal.CTRL_BREAK_EVENT)
                    return
                except OSError:
                    pass
            proc.terminate()

    async def _spawn(self):
        proc = await asyncio.create_subprocess_exec(*self.args, **self.kwargs)
        try:
            self._attach_job(proc)
        except BaseException:
            with suppress(ProcessLookupError):
                proc.kill()
            await asyncio.wait_for(proc.wait(), 2)
            raise
        return proc

    async def __aenter__(self):
        # Keep the inner task so cancellation of the shield cannot lose the handle.
        spawn_task = asyncio.create_task(self._spawn())
        try:
            self.proc = await asyncio.shield(spawn_task)
            return self.proc
        except asyncio.CancelledError:
            # If cancellation hit mid-spawn, the process may already exist.
            # Finish the spawn to obtain the handle, clean it up, then re-raise.
            self.proc = await spawn_task
            # Drain & close deterministically
            try:
                if self.proc.returncode is None:
                    self._terminate_gracefully(self.proc)
                    try:
                        await asyncio.wait_for(self.proc.communicate(), 5)
                    except asyncio.TimeoutError:
                        with suppress(ProcessLookupError):
                            self.proc.kill()
                        self._close_job()
                        with suppress(asyncio.TimeoutError):
                            await asyncio.wait_for(self.proc.communicate(), 2)
            finally:
                self._close_job()
            raise

    async def __aexit__(self, exc_type, exc_val, exc_tb):
        p = self.proc
        self.proc = None

        try:
            if p.returncode is None:
                # Try to end things gracefully
                self._terminate_gracefully(p)
                try:
                    await asyncio.wait_for(p.communicate(), 5)
                except asyncio.TimeoutError:
                    with suppress(ProcessLookupError):
                        p.kill()
                    self._close_job()

                with suppress(asyncio.TimeoutError):
                    await asyncio.wait_for(p.communicate(), 2)
        except asyncio.CancelledError:
            # Ensure the subprocess is cleaned after without hanging forever
            # if a child refuses to exit.
            try:
                await asyncio.wait_for(p.communicate(), 5)
            except asyncio.TimeoutError:
                with suppress(ProcessLookupError):
                    p.kill()
                self._close_job()
                with suppress(asyncio.TimeoutError):
                    await asyncio.wait_for(p.communicate(), 2)
            # We did the cleanup; now propagate cancel.
            raise
        finally:
            self._close_job()
        # return False -> propagate any exception from the 'with' body
        return False


class StdoutAsyncSubprocess(AsyncSubprocess):
    def _default_kwargs(self) -> dict:
        return {
            "stdin": asyncio.subprocess.DEVNULL,
            "stdout": asyncio.subprocess.PIPE,
            "stderr": asyncio.subprocess.STDOUT,
        }


class SilentAsyncSubprocess(AsyncSubprocess):
    def _default_kwargs(self) -> dict:
        return {
            "stdin": asyncio.subprocess.DEVNULL,
            "stdout": asyncio.subprocess.DEVNULL,
            "stderr": asyncio.subprocess.DEVNULL,
        }


def wait_for_future(fut, timeout: float = 60, poll_interval: float = 0.5):
    """
    Wait for a Future to complete without blocking signal handling.

    Args:
        fut: The Future to wait for
        timeout: Maximum time to wait in seconds (default: 60)
        poll_interval: How often to check if done in seconds (default: 0.5)

    Returns:
        The result of the Future

    Raises:
        TimeoutError: If the Future doesn't complete within timeout
        Exception: Whatever exception the Future raised, if any
    """
    start_time = time.monotonic()

    try:
        while not fut.done() and (time.monotonic() - start_time) < timeout:
            time.sleep(poll_interval)
    except KeyboardInterrupt:
        # Ctrl-C: cancel the in-flight coroutine so a stuck daemon operation
        # (e.g. the stop/start retry loop) doesn't keep running in the
        # background loop after we unwind, then propagate the interrupt.
        fut.cancel()
        raise

    if not fut.done():
        fut.cancel()
        raise TimeoutError(f"Operation timed out after {timeout} seconds")

    return fut.result()

def run_detached_thread(name: str, target: Callable[[], Any]) -> threading.Thread:
    """Run a synchronous callable on a detached daemon thread.

    Intended for best-effort cleanup of blocking native calls where waiting for
    completion would risk hanging pytest teardown.
    """
    thread = threading.Thread(
        target=target,
        name=name,
        daemon=True,
    )
    thread.start()
    return thread
