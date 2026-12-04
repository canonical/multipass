# pylint: disable=broad-exception-caught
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

"""Pytest customizations."""

import sys
import subprocess
import shutil
import json
import logging
import threading
import re
import operator
import atexit
import time
import os
from contextlib import contextmanager, ExitStack, suppress
from functools import partial
from packaging import version
from packaging.specifiers import SpecifierSet

import pytest

from cli.utilities import (
    wait_for_future,
    get_sudo_tool,
    run_in_new_interpreter,
    BackgroundEventLoop,
    TempDirectory,
)

from cli.multipass import (
    Output,
    multipass,
    default_driver_name,
    default_daemon_controller,
    launch,
    nuke_all_instances,
    determine_storage_dir,
    determine_bin_dir,
    determine_data_dir,
    get_multipass_path,
    get_multipassd_path,
    get_multipass_version,
    TestSessionFailure,
)

from cli.config import cfg
from cli.controller import (
    CONTROLLERS,
    MultipassdGovernor,
    StandaloneMultipassdController,
    ControllerPrerequisiteError,
)


def pytest_addoption(parser):
    """Populate command line args for the CLI tests."""

    def kv_option_type(arg):
        name, n = arg.split("=", 1)
        return (name, int(n))

    parser.addoption(
        "--bin-dir",
        action="store",
        help="Directory to look for the multipass binaries.",
    )

    parser.addoption(
        "--storage-dir",
        action="store",
        help="Storage directory for multipass.",
    )

    parser.addoption(
        "--print-daemon-output",
        action="store_true",
        help="Print daemon output to stdout",
    )

    parser.addoption(
        "--print-cli-output",
        action="store_true",
        help="Print CLI output to stdout",
    )

    parser.addoption(
        "--print-all-output",
        action="store_true",
        help="Shorthand for --print-daemon-output and --print-cli-output.",
    )

    parser.addoption(
        "--remove-all-instances",
        action="store_true",
        help="Remove all instances from `data-root` before starting testing.",
    )

    parser.addoption(
        "--driver",
        default="auto",
        help="Backend to use.",
    )

    parser.addoption(
        "--daemon-controller",
        default="auto",
        help="Daemon controller to use.",
        choices=["standalone", "snap", "launchd", "winsvc", "none", "auto"],
    )

    parser.addoption(
        "--vm-cpus",
        default="2",
        help="Default CPU count to use for launching test VMs.",
    )

    parser.addoption(
        "--vm-memory",
        default="1G",
        help="Default memory size to use for launching test VMs.",
    )

    parser.addoption(
        "--vm-disk",
        default="6G",
        help="Default disk size to use for launching test VMs.",
    )

    parser.addoption(
        "--vm-image",
        default="noble",
        help="Default image to use for launching test VMs.",
    )

    parser.addoption(
        "--cmd-retries",
        action="extend",
        nargs="+",
        dest="cmd_retries",
        type=kv_option_type,
        metavar="CMD=N[ CMD=N...]",
        default=[("launch", 3)],
        help="Per-command retry override; may be given multiple times. "
        "Example: --cmd-retries launch=3 delete=1",
    )

    parser.addoption(
        "--cmd-timeouts",
        action="extend",
        nargs="+",
        dest="cmd_timeouts",
        type=kv_option_type,
        metavar="CMD=N[,CMD=N...]",
        default=[
            ("launch", 600),
            ("stop", 180),
            ("mount", 180),
            ("restart", 240),
            ("delete", 90),
            ("exec", 270),
            ("start", 180),
            ("unmount", 45),
            ("umount", 45),
        ],
        help="Per-command timeout override; may be given multiple times. "
        "Example: --cmd-timeouts launch=180 start=60",
    )

    parser.addoption(
        "--no-daemon-health-check",
        action="store_true",
        help="Disable the daemon health check that runs before each CLI command.",
    )

    parser.addoption(
        "--health-check-timeout",
        default=15,
        type=int,
        help="Timeout (seconds) for each probe of the per-step daemon health check.",
    )

    parser.addoption(
        "--health-check-attempts",
        default=3,
        type=int,
        help="Number of probes before the daemon health check gives up.",
    )

    parser.addoption(
        "--health-check-retry-delay",
        default=2,
        type=float,
        help="Delay (seconds) between daemon health check probes.",
    )


def pytest_configure(config):
    """Validate command line args."""
    logging.basicConfig(level=logging.INFO,
                        format="[%(levelname)s] %(message)s")

    if (
        config.getoption("--daemon-controller") == "standalone"
        and config.getoption("--bin-dir") is None
    ):
        pytest.exit(
            "ERROR: The `--bin-dir` argument is required when 'standalone' controller is used.",
            returncode=1,
        )

    cfg.bin_dir = config.getoption("--bin-dir")
    cfg.storage_dir = config.getoption("--storage-dir")
    cfg.print_daemon_output = config.getoption(
        "--print-daemon-output")
    cfg.print_cli_output = config.getoption("--print-cli-output")

    if config.getoption("--print-all-output"):
        cfg.print_daemon_output = True
        cfg.print_cli_output = True

    cfg.remove_all_instances = config.getoption(
        "--remove-all-instances")
    driver_option = config.getoption("--driver")
    daemon_controller_option = config.getoption("--daemon-controller")
    cfg.driver = default_driver_name() if driver_option == "auto" else driver_option
    cfg.daemon_controller = default_daemon_controller(
    ) if daemon_controller_option == "auto" else daemon_controller_option

    cfg.vm.cpus = config.getoption("--vm-cpus")
    cfg.vm.memory = config.getoption("--vm-memory")
    cfg.vm.disk = config.getoption("--vm-disk")
    cfg.vm.image = config.getoption("--vm-image")

    for name, value in config.getoption("cmd_retries"):
        setattr(cfg.retries, name, value)

    for name, value in config.getoption("cmd_timeouts"):
        setattr(cfg.timeouts, name, value)

    cfg.daemon_health_check = not config.getoption(
        "--no-daemon-health-check")
    cfg.health_check_timeout = config.getoption("--health-check-timeout")
    cfg.health_check_attempts = config.getoption("--health-check-attempts")
    cfg.health_check_retry_delay = config.getoption("--health-check-retry-delay")

    # If user gave --storage-dir, use it
    if not cfg.storage_dir:
        if cfg.daemon_controller in ["standalone", "none"]:
            cfg.storage_dir = make_temporary_storage_dir()
        else:
            cfg.storage_dir = determine_storage_dir()

    assert cfg.storage_dir
    cfg.bin_dir = determine_bin_dir()
    cfg.data_dir = determine_data_dir()

    logging.debug(f"pytest_configure :: final config {cfg}")


def pytest_runtest_makereport(item, call):
    """Abort the session once any test phase raises TestSessionFailure.

    pytest checks `session.shouldfail` between tests, so the current test
    finishes (including teardown) and no further tests run.
    """
    if call.excinfo is not None and call.excinfo.errisinstance(TestSessionFailure):
        item.session.shouldfail = str(call.excinfo.value)


def pytest_assertrepr_compare(op, left, right):
    """Custom assert pretty-printer for `"pattern" in Output()`"""

    if isinstance(right, Output) and op == "in":
        lines = [
            f"❌ A text matching the pattern `{left}` not found in actual CLI command output:",
            "",  # Empty line for spacing
        ]
        # Split the content by lines and add each as a separate list item
        content_lines = right.content.split("\n")
        lines.extend(content_lines)
        lines.append("")  # Empty line at the end
        return lines
    return None


def pytest_collection_modifyitems(config, items):
    def maybe_skip_mount_test(item):
        callspec = getattr(item, "callspec", None)
        if not item.get_closest_marker("mount"):
            return
        if not callspec.params.get("mount_type") == "native":
            return

        if sys.platform == "win32":
            item.add_marker(
                pytest.mark.skip(
                    "Skipped -- Testing native mounts in Windows is not supported yet."
                )
            )
            return

        if (
            config.getoption("--daemon-controller") == "standalone"
            and config.getoption("--driver") == "qemu"
        ):
            qemu = shutil.which("qemu-system-x86_64")
            if qemu:
                out = subprocess.check_output([qemu, "--help"], text=True)
                if all(s in out for s in ["uid_map", "gid_map"]):
                    # Supports uid/gid mapping
                    return
            item.add_marker(
                pytest.mark.skip(
                    f"Skipped -- QEMU in environment ({qemu}) does not support UID/GID mapping."
                )
            )
            return

    def maybe_skip_clone_test(item):
        if not item.get_closest_marker("clone"):
            return

        if config.getoption("--driver") == "lxd":
            item.add_marker(
                pytest.mark.skip(
                    "Skipped -- LXD driver does not support the `clone` feature."
                )
            )

    def maybe_skip_snapshot_test(item):
        if not (
            item.get_closest_marker("snapshot")
            or item.get_closest_marker("snapshots")
        ):
            return
        if config.getoption("--driver") == "lxd":
            item.add_marker(
                pytest.mark.skip(
                    "Skipped -- LXD driver does not support the `snapshot` feature."
                )
            )
        if config.getoption("--driver") == "applevz":
            item.add_marker(
                pytest.mark.skip(
                    "Skipped -- AppleVZ driver does not support the `snapshot` feature."
                )
            )

    def maybe_skip_suspend_test(item):
        if not item.get_closest_marker("suspend"):
            return
        if config.getoption("--driver") == "applevz":
            item.add_marker(
                pytest.mark.skip(
                    "Skipped -- AppleVZ driver does not support suspend/restore."
                )
            )

    def maybe_skip_az_test(item):
        if not item.get_closest_marker("az"):
            return
        # hcs is the successor of the deprecated `hyperv` backend and does
        # support availability zones -- only the legacy `hyperv` backend is
        # excluded here.
        if cfg.driver == "hyperv":
            item.add_marker(
                pytest.mark.skip(
                    f"Skipped -- {cfg.driver} driver does not "
                    "support availability zones."
                )
            )

    for item in items:
        maybe_skip_mount_test(item)
        maybe_skip_clone_test(item)
        maybe_skip_snapshot_test(item)
        maybe_skip_suspend_test(item)
        maybe_skip_az_test(item)
        if item.get_closest_marker("requires_multipass"):
            if "_check_requires_multipass" not in item.fixturenames:
                daemon_fixtures = (
                    "multipassd",
                    "multipassd_class_scoped",
                    "multipassd_session_scoped",
                    "_daemon_running",
                )
                after = max(
                    (
                        item.fixturenames.index(name) + 1
                        for name in daemon_fixtures
                        if name in item.fixturenames
                    ),
                    default=0,
                )
                item.fixturenames.insert(after, "_check_requires_multipass")


def pytest_runtest_setup(item):
    OPS = {
        ">": operator.gt,
        ">=": operator.ge,
        "<": operator.lt,
        "<=": operator.le,
        "==": operator.eq,
        "!=": operator.ne,
    }
    mark = item.get_closest_marker("requires_version")

    if not mark:
        return

    multipass_version = get_multipass_version()

    expr = mark.args[0]
    match = re.match(r"(<=|>=|==|!=|<|>)(.+)", expr)
    if not match:
        raise ValueError(f"Invalid version spec: {expr}")

    op_str, ver_str = match.groups()

    current = version.parse(multipass_version)
    target = version.parse(ver_str)

    op = OPS.get(op_str)
    if not op:
        raise ValueError(f"Invalid op in requires_version: {op_str}")

    if not op(current, target):
        pytest.skip(
            f"Version-gated test {item} skipped ({current} {op_str} {target})")


def remove_temporary_storage_dir(target_dir, retries=1, delay=0.5):
    import os
    import shutil
    import stat
    import time

    def _handle_remove_readonly(func, path, exc):
        if isinstance(exc, PermissionError):
            os.chmod(path, stat.S_IWRITE)
            func(path)
        else:
            raise exc

    for attempt in range(retries):
        try:
            shutil.rmtree(target_dir, onexc=_handle_remove_readonly)
            return
        except PermissionError:
            if attempt + 1 >= retries:
                raise
            time.sleep(delay)


def make_temporary_storage_dir():
    # Otherwise, create a temp dir for the whole session
    with TempDirectory(delete=False) as tmpdir:

        def cleanup():
            """Since the daemon owns the data_root on startup
            a non-root user cannot remove it. Therefore, try
            privilege escalation if nuking as normal fails."""
            try:
                remove_temporary_storage_dir(
                    str(tmpdir), retries=5 if sys.platform == "win32" else 1
                )
                print(f"\n🧹 ✅ Cleaned up {tmpdir} normally.")
            except PermissionError:
                print(
                    f"\n🧹 ⚠️ Permission denied, escalating privilege {tmpdir}")
                run_in_new_interpreter(
                    remove_temporary_storage_dir,
                    str(tmpdir),
                    5 if sys.platform == "win32" else 1,
                    privileged=True,
                )

        # Register finalizer to cleanup on exit
        atexit.register(cleanup)
        return str(tmpdir)


@pytest.fixture(autouse=True, scope="session")
def ensure_multipass_binaries_are_present():
    try:
        get_multipass_path()
    except FileNotFoundError:
        pytest.exit(
            "ERROR: Could not locate the `multipass` binary!",
            returncode=1,
        )

    if cfg.daemon_controller == "standalone" and not get_multipassd_path():
        pytest.exit(
            "ERROR: Could not locate the `multipassd` binary!",
            returncode=1,
        )


def _inhibit_system_sleep():
    """
    Prevent macOS from idle-sleeping (and App-Napping) the test process.

    During system sleep the sudo keep-alive thread is frozen, yet sudo measures
    its credential timeout against Darwin's CLOCK_MONOTONIC, which keeps counting
    while the system is asleep (see clock_gettime(3)). A sleep longer than
    `timestamp_timeout` therefore silently expires the sudo ticket even though the
    keep-alive "only missed" what it thinks is a short interval. Holding a power
    assertion for the duration of the session keeps the machine awake so the
    keep-alive can always run.
    """
    if sys.platform != "darwin":
        return

    if not shutil.which("caffeinate"):
        logging.warning(
            "caffeinate not found; cannot inhibit system sleep. "
            "The sudo ticket may expire if the machine idle-sleeps."
        )
        return

    # -d display, -i idle system, -m disk, -s system (on AC), -u user active.
    # -w <pid>: caffeinate exits automatically when this process exits, so the
    # power assertion can never outlive the test session and needs no teardown.
    subprocess.Popen(
        ["caffeinate", "-dimsu", "-w", str(os.getpid())],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def _gsudo_status(gsudo_exe):
    result = subprocess.run(
        [gsudo_exe, "status", "--json"],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    if result.returncode == 0 and result.stdout.strip():
        with suppress(json.JSONDecodeError):
            return json.loads(result.stdout)
    return {}


@pytest.fixture(autouse=True, scope="session")
def ensure_sudo_auth():
    """Ensure sudo is authenticated before running tests"""
    try:
        if sys.platform == "win32":
            gsudo_exe = get_sudo_tool()[0]
            status = _gsudo_status(gsudo_exe)
            if status.get("IsElevated") or status.get("CacheAvailable"):
                yield
                return

            pid = str(os.getpid())
            result = subprocess.run(
                [gsudo_exe, "cache", "on", "-p", pid, "-d", "-1"],
                capture_output=True,
                text=True,
                timeout=90,
                check=False,
            )
            if result.returncode != 0:
                detail = (result.stderr or result.stdout or "").strip()
                pytest.fail(
                    f"Failed to start gsudo credentials cache (exit {result.returncode}): {detail}"
                )
            try:
                yield
            finally:
                subprocess.run(
                    [gsudo_exe, "cache", "off", "-p", pid],
                    capture_output=True,
                    timeout=30,
                    check=False,
                )
            return

        # Test if sudo is already authenticated
        result = subprocess.run(
            [*get_sudo_tool(), "-n", "true"],
            capture_output=True,
            timeout=90,
            check=False,
        )

        if result.returncode != 0:
            message = (
                "🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒\n"
                "Multipass CLI tests require `sudo` authentication.\n"
                "This only needs to be done once per session.\n"
                "You'll be prompted to enter your password now.\n"
                "🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒🔒\n"
            )

            sys.stdout.write(f"\n\n{message}")
            sys.stdout.flush()

            subprocess.run([*get_sudo_tool(), "-v"], check=True)

        # Keep the machine awake so the keep-alive thread below is never frozen
        # by idle sleep (which would let the sudo ticket lapse on macOS).
        _inhibit_system_sleep()

        stop_keepalive = threading.Event()

        # Renew the sudo credentials ticket by issuing sudo periodically.
        def _keep_sudo_alive():
            """Background thread that periodically refreshes sudo auth"""
            last_tick = time.monotonic()
            while not stop_keepalive.is_set():
                with suppress(Exception):
                    now = time.monotonic()
                    elapsed = now - last_tick
                    logging.debug(
                        f"sudo keepalive tick :: {elapsed:.1f}s since last tick")
                    last_tick = now
                    # A bounded timeout is essential: sudo can block for minutes
                    # inside its authorization machinery (OpenDirectory, DNS, the
                    # timestamp-file lock). Without it, a single stalled refresh
                    # freezes the whole loop and the ticket silently expires.
                    result = subprocess.run(
                        [*get_sudo_tool(), "-n", "-v"],
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                        timeout=30,
                        check=False,
                    )
                    logging.debug(
                        f"sudo keepalive tick :: exit={result.returncode}s")
                stop_keepalive.wait(60)  # refresh every minute

        sudo_keepalive_thread = threading.Thread(
            target=_keep_sudo_alive, daemon=True)
        sudo_keepalive_thread.start()
        yield
        stop_keepalive.set()
        sudo_keepalive_thread.join()
    except subprocess.TimeoutExpired:
        pytest.skip("Cannot authenticate sudo non-interactively")


def set_driver(controller):
    if multipass("get", "local.driver") != cfg.driver:
        assert multipass("set", f"local.driver={cfg.driver}")
        controller.wait_for_restart()


def make_daemon_controller(kind):
    # Return a partial so the controller can be instantiated on demand.
    controllers = {
        **{name: partial(cls) for name, cls in CONTROLLERS.items()},
        "standalone": partial(StandaloneMultipassdController, cfg.storage_dir),
        "none": lambda: None,
    }

    if kind in controllers:
        return controllers[kind]

    raise NotImplementedError(f"No such daemon controller is known: `{kind}`")


@pytest.fixture(scope="session", autouse=True)
def environment_setup():
    if cfg.daemon_controller == "none":
        sys.stdout.write("Skipping environment setup for the daemon.")
        yield
        return

    cntrl = make_daemon_controller(cfg.daemon_controller)
    controller_class = cntrl.func

    def has_static_method(cls, name):
        for base in cls.__mro__:
            if name in base.__dict__:
                return isinstance(base.__dict__[name], staticmethod)
        return False

    logging.debug("environment_setup :: setup")
    if has_static_method(controller_class, "setup_environment"):
        controller_class.setup_environment()

    yield

    logging.debug("environment_setup :: teardown")
    if has_static_method(controller_class, "teardown_environment"):
        controller_class.teardown_environment()


def _delete_all_instances(**kwargs):
    """Delete all instances using `--force`, falling back to `--purge` on older versions."""
    with multipass("delete", "--all", "--force", **kwargs) as result:
        if result:
            return result
    return multipass("delete", "--all", "--purge", **kwargs)


@contextmanager
def multipassd_impl():
    if cfg.daemon_controller == "none":
        sys.stdout.write("Skipping launching the daemon.")
        yield None
        return

    try:
        controller = make_daemon_controller(cfg.daemon_controller)()
    except ControllerPrerequisiteError as exc:
        raise TestSessionFailure(str(exc)) from exc

    with ExitStack() as stack:
        loop = stack.enter_context(BackgroundEventLoop())
        governor = MultipassdGovernor(
            controller,
            loop,
            cfg.print_daemon_output,
        )

        # Ensure that the governor.stop() is called on context exit.
        stack.callback(lambda: wait_for_future(
            loop.run(governor.stop_async())))

        if cfg.remove_all_instances and wait_for_future(loop.run(controller.is_active())):
            with suppress(Exception):
                logging.debug(
                    "multipassd_impl :: deleting existing instances before stopping daemon"
                )
                _delete_all_instances(retry=0)

        # Stop the governor if already running (for cleanup)
        wait_for_future(loop.run(governor.stop_async()))

        if cfg.remove_all_instances:
            run_in_new_interpreter(
                nuke_all_instances, cfg.data_dir, cfg.driver, privileged=True
            )

        # Start the governor
        wait_for_future(loop.run(governor.start_async()))

        # Ensure the right driver is set
        set_driver(governor)

        if cfg.remove_all_instances:
            with _delete_all_instances() as result:
                if not result:
                    logging.warning(
                        f"multipassd_impl :: `multipass delete --all` failed: {result.content}"
                    )

        cfg.active_governor = governor
        try:
            yield governor
        finally:
            cfg.active_governor = None


@pytest.fixture(scope="function")
def _check_requires_multipass(request):
    """Evaluate `@requires_multipass(...)` markers after the daemon is up."""
    marks = list(request.node.iter_markers("requires_multipass"))
    if not marks:
        return

    current = get_multipass_version()
    for mark in marks:
        spec = mark.args[0]
        if current not in SpecifierSet(spec):
            pytest.skip(f"Requires Multipass {spec} (got {current})")


@pytest.fixture(scope="function")
def multipassd():
    with multipassd_impl() as daemon:
        yield daemon


@pytest.fixture
def feat_snapshot():
    yield cfg.driver != "lxd"


@pytest.fixture(scope="class")
def multipassd_class_scoped(request):
    with multipassd_impl() as daemon:
        request.cls.multipassd = daemon
        yield daemon

@pytest.fixture(scope="session")
def multipassd_session_scoped():
    with multipassd_impl() as daemon:
        yield daemon

@pytest.fixture
def windows_privileged_mounts(multipassd):
    if sys.platform == "win32":
        # Check if privileged mounts are already enabled
        if "true" in multipass("get", "local.privileged-mounts"):
            return
        if multipassd is None:
            pytest.skip(
                "Requires local.privileged-mounts=true or a daemon controller"
            )
        assert multipass("set", "local.privileged-mounts=1")
        multipassd.wait_for_restart()


@pytest.fixture(scope="function")
def instance(request):
    """Launch a VM and ensure cleanup."""

    with launch(request.param if hasattr(request, "param") else None) as inst:  # pylint: disable=R1732
        yield inst
