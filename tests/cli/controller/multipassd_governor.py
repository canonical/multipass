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

"""Asyncio-based Multipassd Controller"""

import asyncio
import logging
import re
import sys
import threading
from contextlib import asynccontextmanager, suppress
from typing import Optional

import pytest

from cli.config import cfg
from cli.multipass import (
    authenticate_client_cert,
    get_client_cert_path,
    get_multipass_env,
    get_multipass_path,
    parse_multipass_versions,
    Output,
    TestSessionFailure,
    TestCaseFailure
)
from cli.utilities import (
    SilentAsyncSubprocess,
    StdoutAsyncSubprocess,
    retry,
    run_in_new_interpreter_async,
)

from .multipassd_controller import MultipassdController


class MultipassdGovernor:
    """
    Orchestrates the lifecycle of the **multipassd** daemon during tests.
    """

    def __init__(
        self, controller: MultipassdController, asyncio_loop, print_daemon_output=True
    ):
        self.asyncio_loop = asyncio_loop
        self.print_daemon_output = print_daemon_output
        self.controller = controller
        self.daemon_ready_event = threading.Event()
        self.daemon_stopped_event = threading.Event()
        self._health_state_lock = threading.Lock()
        self._lifecycle_lock = asyncio.Lock()
        self._start_in_progress = False
        self.monitor_task = None
        self.daemon_failure = None
        self._reset_state()

    def _reset_state(self):
        self.monitor_task = None
        self.graceful_exit_initiated = False
        self.daemon_ready_event.clear()
        self.daemon_stopped_event.set()

    def _get_error_patterns(self):
        return {
            r".*dnsmasq: failed to create listening socket.*": "Could not bind dnsmasq to port 53, is there another process running?",
            r'.*Failed to get shared "write" lock.*': "Cannot open an image file for writing, is another process holding a write lock?",
            r".*Only one usage of each socket address.*": "Could not bind gRPC port -- is there another daemon process running?",
        }

    async def _read_stream(self):
        """Read from stream line by line and print if enabled"""
        logging.debug("multipassd-governor :: read_stream start")
        try:
            async for line in self.controller.follow_output():
                if self.print_daemon_output:
                    print(line, end="")

                for pattern, reason in self._get_error_patterns().items():
                    if re.search(pattern, line):
                        return reason

        except Exception as e:
            if self.print_daemon_output:
                print(f"Error in log reader: {e}", file=sys.stderr)
        logging.debug("multipassd-governor :: read_stream finish")

    async def _monitor(self):
        """Monitor the daemon process"""
        error_reasons = []

        # Create tasks to read both stdout and stderr
        stdout_task = asyncio.create_task(self._read_stream())

        try:
            # Wait for process to exit
            returncode = await self.controller.wait_exit()

            # Wait for stream reading to complete.
            if not stdout_task.done():
                stdout_task.cancel()

            try:
                error_reason = await stdout_task
            except asyncio.CancelledError:
                # A cancellation of this task that lands while awaiting
                # stdout_task is forwarded to it, so it surfaces here as the
                # child's CancelledError. Honour it.
                if asyncio.current_task().cancelling():
                    raise
                error_reason = None

            if error_reason:
                error_reasons.append(
                    f"\nReason: {error_reason}")

            # Check exit status
            if (self.graceful_exit_initiated and returncode == 0) or returncode == 42:
                return  # Normal exit

            if returncode is None:
                # Unable to determine the exit code.
                logging.warning(
                    "multipassd-governor :: monitor task -- unable to determine daemon exit code")
                return

            # Abnormal exit
            reasons = "\n".join(error_reasons) if error_reasons else ""

            # If the daemon has exited with a failure, subsequent attempts are most likely
            # to fail. Hence, abort the whole session.
            if returncode == 1:
                raise TestSessionFailure(
                    f"FATAL: multipassd died with code {returncode}!{reasons}"
                )
            raise TestCaseFailure(
                f"FATAL: multipassd died with code {returncode}!{reasons}"
            )

        except asyncio.CancelledError:
            # Task was cancelled, this is expected during shutdown. Drain the
            # stream reader (mirror the normal path above) so its subscription
            # cleanup runs deterministically before we propagate the cancel.
            if not stdout_task.done():
                stdout_task.cancel()
            await stdout_task
            raise

    async def on_monitor_exit(self, task):
        logging.debug(
            f"multipassd-governor :: monitor task exited (cancelled: {task.cancelled()})"
        )
        if task.cancelled():
            return

        # Retrieve the monitor's failure (if any) so it isn't lost, and keep it
        # around for check_health() to report on the next test step.
        failure = task.exception()

        async with self._lifecycle_lock:
            multipassd_settings_changed_code = 42
            daemon_exit_code = await self.controller.exit_code()
            # Never auto-restart while a graceful stop owns the lifecycle; a
            # restart here would fight the stop and bring the daemon back up.
            needs_restarting = (
                not self.controller.supports_self_autorestart()
                and not self.graceful_exit_initiated
                and daemon_exit_code == multipassd_settings_changed_code
            )
            if failure is not None:
                logging.error(f"multipassd-governor :: daemon failed: {failure}")
            with self._health_state_lock:
                if failure is not None:
                    self.daemon_failure = failure
                self._reset_state()
            if needs_restarting:
                logging.debug("multipassd-governor :: daemon auto-restarting")
                self.asyncio_loop.run_fn(
                    lambda: asyncio.create_task(self.start_async()))

    async def _ensure_client_certs_are_created(self):
        # Call multipass cli to create the client certs
        async with SilentAsyncSubprocess(
            get_multipass_path(),
            "version",
            env=get_multipass_env(),
        ) as version_proc:
            await asyncio.wait_for(version_proc.wait(), timeout=10)

    async def _authenticate_client_cert(self):
        # It's important that we get the cert path here instead of under
        # run_as_privileged.
        cert_path = get_client_cert_path()
        # Authenticate the client against the daemon. Offload the blocking
        # subprocess to a worker thread so it can't stall the event loop.
        result = await run_in_new_interpreter_async(
            authenticate_client_cert, str(cert_path), cfg.data_dir, privileged=True
        )
        if result.returncode != 0:
            raise TestSessionFailure(
                f"Client certificate authentication failed (exit {result.returncode})"
            )

    @asynccontextmanager
    async def _starting(self):
        """Hold the lifecycle lock for a start, flagging it so a concurrent
        `stop_async` can pre-empt it (see there)."""
        async with self._lifecycle_lock:
            self._start_in_progress = True
            try:
                yield
            finally:
                self._start_in_progress = False

    async def start_async(self):
        """Start the multipassd daemon"""
        logging.debug("multipassd-governor :: start called")

        def _cancel(t: Optional[asyncio.Task]):
            if t and not t.done():
                t.cancel()

        async def _drain(t: Optional[asyncio.Task]):
            if t:
                with suppress(asyncio.CancelledError):
                    await t

        async with self._starting():
            # A prior stop_async leaves `graceful_exit_initiated` set; clear it
            # so a daemon exit *during startup* isn't misread as "graceful".
            self.graceful_exit_initiated = False
            await self._ensure_client_certs_are_created()
            await self._authenticate_client_cert()

            await self.controller.start()

            # Start monitoring task
            monitor_task = asyncio.create_task(
                self._monitor(), name="monitor_task")
            monitor_task.add_done_callback(
                lambda t: asyncio.create_task(self.on_monitor_exit(t))
            )

            ready_task = asyncio.create_task(
                self.wait_for_multipassd_ready(), name="wait_for_ready_task"
            )

            done, _ = await asyncio.wait(
                {ready_task, monitor_task},
                return_when=asyncio.FIRST_COMPLETED,
            )

            if monitor_task in done:
                _cancel(ready_task)
                await _drain(ready_task)
                await monitor_task
                raise TestCaseFailure("daemon exited during startup")

            # Wait for daemon to be ready
            try:
                ready = await ready_task
            except TestSessionFailure as ex:
                logging.warning(
                    "⚠️ multipassd not ready (%s), attempting graceful shutdown...", ex
                )
                self.monitor_task = monitor_task
                await self._stop_locked()
                pytest.exit(
                    f"Tests cannot proceed: {ex}",
                    returncode=12,
                )

            if not ready:
                logging.warning(
                    "⚠️ multipassd not ready, attempting graceful shutdown...")
                self.monitor_task = monitor_task
                await self._stop_locked()
                pytest.exit(
                    "Tests cannot proceed, multipassd not responding in time.",
                    returncode=12,
                )

            with self._health_state_lock:
                self.monitor_task = monitor_task
                self.daemon_failure = None
                self.daemon_stopped_event.clear()
                self.daemon_ready_event.set()

    async def stop_async(self):
        """Stop the multipassd daemon"""
        logging.debug("multipassd-governor :: stop called")
        if self._start_in_progress:
            # The pending start holds the lifecycle lock until the daemon is
            # ready (or exits), so just waiting for the lock would hang on a
            # daemon that never becomes ready. Stop the daemon first: the start
            # then fails fast ("daemon exited during startup") and releases the
            # lock. The locked stop below is idempotent and finishes the job.
            logging.debug("multipassd-governor :: stop pre-empting a pending start")
            self.graceful_exit_initiated = True
            with self._health_state_lock:
                self.daemon_ready_event.clear()
            with suppress(asyncio.TimeoutError):
                await asyncio.wait_for(self.controller.stop(), timeout=30)
        async with self._lifecycle_lock:
            await self._stop_locked()

    async def _stop_locked(self):
        self.graceful_exit_initiated = True
        with self._health_state_lock:
            self.daemon_ready_event.clear()
        try:
            await asyncio.wait_for(self.controller.stop(), timeout=30)
        except asyncio.TimeoutError:
            logging.warning(
                "⚠️ multipassd stop timed out after 30s; the daemon may still be running."
            )
        except asyncio.CancelledError:
            raise

        if self.monitor_task:
            try:
                await asyncio.wait_for(self.monitor_task, timeout=10)
            except asyncio.TimeoutError:
                print("⚠️ monitor_task still not done, cancelling it...")
                self.monitor_task.cancel()
                try:
                    await self.monitor_task
                except asyncio.CancelledError:
                    print("🪓 monitor_task cancelled")
            except Exception as e:
                print(f"💥 monitor_task failed: {e}")

    async def restart_async(self):
        await self.stop_async()
        await self.start_async()

    def restart(self, timeout=60):
        """Restart the daemon"""
        self.asyncio_loop.run(self.restart_async()).result(timeout=timeout)

    def start(self, timeout=60):
        """Start the daemon"""
        self.asyncio_loop.run(self.start_async()).result(timeout=timeout)

    def stop(self, timeout=60):
        """Stop the daemon"""
        self.asyncio_loop.run(self.stop_async()).result(timeout=timeout)

    def wait_for_shutdown(self, timeout=60):
        if not self.daemon_stopped_event.wait(timeout=timeout):
            raise TimeoutError(f"Daemon did not shut down within {timeout}s")

    def wait_for_start(self, timeout=60):
        if not self.daemon_ready_event.wait(timeout=timeout):
            raise TimeoutError(f"Daemon did not become ready within {timeout}s")

    def check_health(self, timeout=15, attempts=3, retry_delay=2):
        """Verify the daemon is responsive before a test step.

        Raises the recorded failure if the daemon died unexpectedly. No-op when
        the daemon is believed to be intentionally down (the ready latch is
        clear). Otherwise probes the daemon up to `attempts` times, waiting
        `retry_delay` seconds in between, and aborts the session if it never
        responds.
        """
        with self._health_state_lock:
            failure = self.daemon_failure
            ready = self.daemon_ready_event.is_set()
        if failure is not None:
            raise type(failure)(*failure.args) from failure

        if not ready:
            return

        @retry(retries=max(0, attempts - 1), delay=retry_delay)
        def probe():
            return self.asyncio_loop.run(self._probe_healthy(timeout)).result()

        result = probe()
        if not result:
            raise TestSessionFailure(
                f"multipassd is unresponsive after {attempts} "
                f"probes (last: {result.content}); aborting the test session."
            )

    def wait_for_restart(self, timeout=60):
        # Restart events are opaque to us when the controller supports
        # self auto-restart. We need to ensure that the daemon is ready, though.
        if self.controller.supports_self_autorestart():
            self.asyncio_loop.run(
                self.controller.wait_for_self_autorestart()).result()
            logging.debug(
                "multipassd-governor :: daemon auto-restart detected")
            # Wait until daemon is ready
            if not self.asyncio_loop.run(
                self.wait_for_multipassd_ready(timeout=timeout)).result():
                raise TimeoutError(
                    f"Daemon did not become ready after restart within {timeout}s"
                )
            return
        self.wait_for_shutdown(timeout=timeout)
        self.wait_for_start(timeout=timeout)

    @staticmethod
    async def _run_version_probe():
        """Run `multipass version` directly; returns (exitcode, stdout)."""
        async with StdoutAsyncSubprocess(
            get_multipass_path(),
            "version",
            env=get_multipass_env(),
        ) as version_proc:
            stdout, _ = await version_proc.communicate()
            return version_proc.returncode, stdout

    @staticmethod
    async def _probe_healthy(timeout):
        """Probe the daemon with a cheap `version` call.

        Returns an Output that is truthy when the daemon answered within
        `timeout`; otherwise its content describes why the probe failed.
        """
        try:
            exitcode, stdout = await asyncio.wait_for(
                MultipassdGovernor._run_version_probe(), timeout=timeout
            )
        except asyncio.TimeoutError:
            return Output(f"`multipass version` timed out after {timeout}s", 1)
        except asyncio.CancelledError:
            raise
        except Exception as exc:
            return Output(f"`multipass version` failed: {exc!r}", 1)

        text = stdout.decode("utf-8", "replace").strip()
        if exitcode != 0:
            return Output(f"`multipass version` exited {exitcode}: {text}", 1)
        if not any(line.lstrip().startswith("multipassd") for line in text.splitlines()):
            return Output(f"no multipassd version in `multipass version` output: {text}", 1)
        return Output(text, 0)

    @staticmethod
    async def wait_for_multipassd_ready(timeout=60):
        """
        Wait until Multipass daemon starts responding to CLI commands.
        """
        # `asyncio.timeout_at` measures against the event loop's clock.
        loop = asyncio.get_running_loop()
        deadline = loop.time() + timeout

        while loop.time() < deadline:
            try:
                find_stdout = None
                find_exitcode = 0
                async with StdoutAsyncSubprocess(
                    get_multipass_path(),
                    "images",
                    "noble",
                    env=get_multipass_env(),
                ) as find_proc:
                    async with asyncio.timeout_at(deadline):
                        find_stdout, _ = await find_proc.communicate()
                    find_exitcode = find_proc.returncode

                if find_exitcode != 0:
                    if (
                        b"The client is not authenticated with the Multipass service"
                        in find_stdout
                    ):
                        logging.error("Client is not authenticated.")
                        raise TestSessionFailure("Client is not authenticated.")
                    logging.debug(find_stdout)

                # Otherwise, verify the version
                async with asyncio.timeout_at(deadline):
                    _, stdout = await MultipassdGovernor._run_version_probe()
                cli_ver, daemon_ver = parse_multipass_versions(stdout.decode())

                if daemon_ver is not None:
                    if cli_ver == daemon_ver:
                        return True

                    sys.stderr.write(
                        f"Version mismatch detected!\n"
                        f"👉 CLI version: {cli_ver}\n"
                        f"👉 Daemon version: {daemon_ver}\n"
                    )
                    sys.stderr.flush()
                    raise TestSessionFailure(
                        f"Version mismatch detected (CLI: {cli_ver}, Daemon: {daemon_ver})."
                    )

            except asyncio.TimeoutError:
                # Try again.
                continue
            except asyncio.CancelledError:
                raise
            except (AssertionError, TestSessionFailure):
                raise
            except Exception as exc:
                logging.error(exc)

            await asyncio.sleep(0.2)

        sys.stderr.write(
            "\n❌ Fatal error: The daemon did not respond in time!\n")
        sys.stderr.flush()
        return False
