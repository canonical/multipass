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

"""
Windows Service-based controller for multipassd

Implements the MultipassdController Protocol using the Windows Service
Control Manager (SCM).

Notes:
- Assumes the daemon is installed as a Windows service.

"""

import asyncio
import logging
import re
import sys
import subprocess
import threading
from contextlib import suppress
from typing import AsyncIterator, Optional

from cli.utilities import (
    retry,
    StdoutAsyncSubprocess,
    SilentAsyncSubprocess,
    sudo,
    run_detached_thread,
)
from cli.config import cfg
from .controller_exceptions import ControllerPrerequisiteError


class WindowsServiceMultipassdController:
    """SCM-backed controller for multipassd on Windows."""

    @staticmethod
    def get_temp_root() -> Optional[str]:
        return None

    def __init__(self, service_name: Optional[str] = "multipass"):
        if sys.platform != "win32":
            raise ControllerPrerequisiteError(
                "WindowsServiceMultipassdController requires Windows.")

        if cfg.driver == "hyperv":
            result = subprocess.run([*sudo(
                'powershell', '-Command',
                'if ((Get-WindowsOptionalFeature -Online -FeatureName Microsoft-Hyper-V).State -eq "Enabled") { exit 0 } else { exit 1 }'
            )], capture_output=True, check=False)
            if not result.returncode == 0:
                raise ControllerPrerequisiteError(
                    "Hyper-V must be enabled to use the `hyperv` driver!"
                )

        self.service_name = service_name
        ret = subprocess.run(
            ["sc.exe", "query", self.service_name],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )

        if ret.returncode != 0:
            raise ControllerPrerequisiteError(
                f"`Multipass daemon Windows service `{self.service_name}` not found!"
            )

        # Internal state used for autorestart detection
        self._daemon_pid: Optional[int] = None

    async def start(self) -> None:
        """Start the service (idempotent)."""
        # 1056 = ERROR_SERVICE_ALREADY_RUNNING: benign, the service is up.
        await self._run_sc_command("start", benign=(1056,))
        await self._wait_for_state(active=True)

        # Cache current PID for auto-restart detection
        self._daemon_pid = await self._get_pid()

    async def stop(self, graceful: bool = True) -> None:
        """Stop the service gracefully.

        Only `sc stop` is used: force-killing a service that has restart-on-
        failure recovery would make the SCM immediately resurrect it, so a
        stopped-but-not-yet-idle daemon is instead failed fast by
        `_wait_for_state` rather than force-killed.

        1062 = ERROR_SERVICE_NOT_ACTIVE is benign: the service is already
        stopped, which is the desired end state.
        """
        await self._run_sc_command("stop", benign=(1062,))
        await self._wait_for_state(active=False)

    async def _run_sc_command(
        self,
        command: str,
        *,
        retries: int = 360,
        delay: float = 2.0,
        benign: tuple[int, ...] = (),
    ) -> None:
        """Run `sc.exe <command> <service>`, retrying the transient
        ERROR_SERVICE_CANNOT_ACCEPT_CTRL (1061) that the SCM returns while the
        service is mid start/stop.

        `benign` are exit codes that already mean the desired end state (1056
        "already running" for start, 1062 "not active" for stop). Retry —
        telling the user we are waiting — so the in-flight transition can
        settle; raise loudly for any other failure or once the retries run out.
        """
        warned = False

        @retry(retries=retries, delay=delay)
        async def run_command() -> bool:
            nonlocal warned
            async with SilentAsyncSubprocess(
                *sudo("sc.exe", command, self.service_name)
            ) as proc:
                await proc.communicate()
                if proc.returncode in (0, *benign):
                    return True
                if proc.returncode != 1061:
                    raise RuntimeError(
                        f"Failed to {command} service `{self.service_name}`: "
                        f"`sc.exe {command}` exited {proc.returncode}"
                    )
            if not warned:
                logging.warning(
                    "`sc.exe %s %s`: a service-control change is still in "
                    "progress; waiting up to ~%.0fs for it to settle...",
                    command, self.service_name, retries * delay,
                )
                warned = True
            return False

        if not await run_command():
            raise RuntimeError(
                f"`sc.exe {command} {self.service_name}` still had a service-control "
                f"change in progress after {retries} retries"
            )

    async def _wait_for_state(
        self, active: bool, retries: int = 120, delay: float = 0.5
    ) -> None:
        """Poll until the service is RUNNING (active) or not; fail once retries
        run out.

        Bounds the poll so a service that never reaches the desired state fails
        fast with the real condition instead of spinning until the caller's
        external timeout cancels us.
        """

        @retry(retries=retries, delay=delay)
        async def reached_state() -> bool:
            return await self.is_active() == active

        if not await reached_state():
            desired = "running" if active else "stopped"
            raise RuntimeError(
                f"Service `{self.service_name}` did not become {desired} "
                f"after {retries} retries, {delay}s apart"
            )

    async def restart(self) -> None:
        await self.stop(graceful=True)
        await self.start()

    async def follow_output(self) -> AsyncIterator[str]:
        """Yield decoded log lines from Windows Event Log (Application).

        Implementation details:
        - Uses `wevtutil qe` with XPath filter for provider name containing
          "multipass". Because there is no simple built-in "follow" mode,
          we poll using the last seen Record ID.
        - Emits message text only; converts CRLF to LF.
        """
        # Import locally to avoid gating the whole file behind a platform check
        import win32evtlog

        loop = asyncio.get_running_loop()
        q: asyncio.Queue[str] = asyncio.Queue()
        closing = threading.Event()

        pubmeta = win32evtlog.EvtOpenPublisherMetadata(
            "Multipass",          # provider name
        )

        def callback(action, _, handle):
            if closing.is_set():
                return

            # action is one of the EVT_SUBSCRIBE_NOTIFY_* values.
            # We only care about new events.
            if action == win32evtlog.EvtSubscribeActionDeliver:
                try:
                    # Render the event message (can be expensive; done on callback thread)
                    msg = win32evtlog.EvtFormatMessage(
                        Metadata=pubmeta, Event=handle, Flags=win32evtlog.EvtFormatMessageEvent)
                except Exception as ex:
                    msg = f"<unformatted event>: {ex}"

                # Hand off to asyncio loop. In-flight callbacks can outlive the
                # async generator teardown, so re-check `closing` and guard the
                # scheduling in case the loop is already closing.
                if closing.is_set():
                    return
                with suppress(RuntimeError):
                    loop.call_soon_threadsafe(
                        q.put_nowait, msg.replace("\r\n", "\n"))

        signal_event = None  # you can pass a Windows event for shutdown if you want
        flags = win32evtlog.EvtSubscribeToFutureEvents
        channel = "Application"
        query = "*[System[Provider[@Name='Multipass']]]"

        try:
            sub = win32evtlog.EvtSubscribe(
                ChannelPath=channel,
                SignalEvent=signal_event,
                Query=query,
                Callback=callback,
                Flags=flags
            )
        except Exception:
            # Avoid leaking the publisher metadata handle if the subscription
            # creation fails (e.g., permissions/invalid query).
            with suppress(Exception):
                pubmeta.Close()
            raise

        def close_eventlog_handles():
            # EvtClose() can block while Windows/pywin32 waits for in-flight callbacks.
            # Keep that native wait off the asyncio loop thread. The thread is daemonized
            # so a stuck EvtClose() cannot keep pytest alive.
            with suppress(Exception):
                sub.Close()

            # Close publisher metadata only after the subscription close returns,
            # because callbacks may still use it while EvtClose() drains.
            with suppress(Exception):
                pubmeta.Close()

        try:
            while True:
                msg = await q.get()
                yield msg
        finally:
            closing.set()
            run_detached_thread("close-multipass-eventlog-subscription", close_eventlog_handles)

    async def is_active(self) -> bool:
        state = await self._get_state()
        # START_PENDING/STOP_PENDING/etc. are transitional: the service is still
        # present, so wait_exit()/_wait_for_state() must keep polling until it
        # reaches "STOPPED" rather than bailing mid transition.
        return state is not None and state != "STOPPED"

    async def wait_exit(self) -> Optional[int]:
        # Wait until the service is confirmed STOPPED. Ignore transient query
        # failures so a single failed `sc.exe queryex` cannot falsely report a
        # still-running service as exited.
        consecutive_failures = 0
        max_consecutive_failures = 5
        while True:
            state = await self._get_state()
            if state == "STOPPED":
                return await self.exit_code()
            if state is None:
                consecutive_failures += 1
                if consecutive_failures >= max_consecutive_failures:
                    logging.warning(
                        "winsvc :: failed to query service state %d times in a row; "
                        "treating service exit code as unknown",
                        consecutive_failures,
                    )
                    return None
            else:
                consecutive_failures = 0
            await asyncio.sleep(0.5)

    def supports_self_autorestart(self) -> bool:
        return True

    async def wait_for_self_autorestart(self, timeout: int = 60) -> None:
        async def _wait():
            current = self._daemon_pid
            while not current or current == self._daemon_pid:
                current = await self._get_pid()
                await asyncio.sleep(0.3)  # polling interval
            self._daemon_pid = current

        await asyncio.wait_for(_wait(), timeout)

    async def exit_code(self) -> Optional[int]:
        """Return SERVICE_EXIT_CODE when WIN32_EXIT_CODE is
        ERROR_SERVICE_SPECIFIC_ERROR (1066), else WIN32_EXIT_CODE, else None."""
        info = await self._query_sc()
        if not info:
            return None

        def _parse_code(key: str) -> Optional[int]:
            raw = info.get(key)
            if raw is None:
                return None
            match = re.search(r"(\d+)", raw)
            return int(match.group(1)) if match else None

        win32_code = _parse_code("WIN32_EXIT_CODE")
        service_code = _parse_code("SERVICE_EXIT_CODE")
        error_service_specific_error = 1066

        if win32_code == error_service_specific_error and service_code is not None:
            return service_code
        if win32_code is not None:
            return win32_code
        return service_code

    async def _get_state(self) -> Optional[str]:
        info = await self._query_sc()
        return info.get("STATE_NAME") if info else None

    async def _get_pid(self) -> Optional[int]:
        info = await self._query_sc()
        if not info:
            return None
        pid = info.get("PID") or info.get("PROCESS_ID")
        if pid:
            try:
                return int(pid)
            except Exception:
                return None
        return None

    async def _query_sc(self) -> dict:
        """Call `sc.exe query[ex]` and parse key/value pairs from output."""

        async with StdoutAsyncSubprocess(*sudo("sc.exe", "queryex", self.service_name)) as query:
            stdout, _ = await query.communicate()
            if query.returncode != 0:
                return {}

            text = stdout.decode("utf-8", "replace")
            info: dict[str, str] = {}

            # STATE line contains numeric code and name; keep the name separately
            m = re.search(
                r"^\s*STATE\s*:\s*\d+\s+([A-Z_]+)", text, re.MULTILINE)
            if m:
                info["STATE_NAME"] = m.group(1).strip()

            # Extract key:value pairs like PID, WIN32_EXIT_CODE, SERVICE_EXIT_CODE
            for key in ("PID", "PROCESS_ID", "WIN32_EXIT_CODE", "SERVICE_EXIT_CODE"):
                km = re.search(
                    rf"^\s*{re.escape(key)}\s*:\s*([^\r\n]+)", text, re.MULTILINE)
                if km:
                    info[key] = km.group(1).strip()

            return info
