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

"""Test helpers for running `multipass` commands and querying instance info."""

import sys
import re
import os
import json
import logging
import subprocess
from contextlib import contextmanager, suppress
from pathlib import Path
from functools import lru_cache
from packaging import version

from cli.utilities import sudo
from cli.config import cfg

from .basics import determine_data_dir
from .multipass_cmd import multipass


def _retrieve_info_field(name, key, runtime_info=True):
    """Run `multipass info` for the given instance and return the specified
    field from the JSON output."""

    info_r = info(name, runtime_info=runtime_info)

    assert name in info_r, f"`info` output does not contain `{name}` key: {str(info_r)}"
    assert (
        key in info_r[name]
    ), f"`info[{name}]` output does not contain `{key}` key: {str(info_r)}"
    return info_r[name][key]


def debug_interactive_shell(name):
    """Open an interactive shell session inside the instance for debugging."""
    with multipass("shell", name, interactive=True) as sh:
        sh.interact()


def info(name, runtime_info=True):
    """
    Get 'multipass info' JSON for instance.

    With runtime_info=False, the in-instance stats (load, disk, memory, IPs, ...) are
    skipped, so the call doesn't need SSH to be reachable.
    """
    args = ["info", "--format=json", f"{name}"]

    if not runtime_info:
        args.append("--no-runtime-information")

    # The guest's ssh connection might bounce during the launch/start.
    # `retry` is here to alleviate that.
    with multipass(*args, retry=5).json() as output:
        assert output, f"info({name}) failed ({output.exitstatus}): {str(output)}"
        assert (
            "info" in output
        ), f"`info` output does not contain `info` key!: {str(output)}"
        return output["info"]


def state(name):
    """Return the current state (e.g., 'Running', 'Stopped') of the instance.

    Skips runtime info, so this reflects the daemon's view only and doesn't check
    that SSH is reachable."""
    return _retrieve_info_field(name, "state", runtime_info=False)


def mounts(name):
    """Return the mounts mapping for the instance."""
    return _retrieve_info_field(name, "mounts")


def snapshot_count(name):
    """Return the number of snapshots for the instance as an integer."""
    return int(_retrieve_info_field(name, "snapshot_count"))


def path_exists(vm_name, *paths):
    """Return True if all given paths exist in the instance, False otherwise.

    Raises if the check itself fails (e.g. the instance is unreachable), so
    such failures aren't mistaken for missing paths.
    """
    posix_paths = [Path(p).as_posix() for p in paths]
    result = multipass(
        "exec", vm_name, "--", "ls", "-d", "--", *posix_paths, timeout=180
    )
    if result:
        return True
    if "No such file or directory" in result.content:
        return False
    raise AssertionError(
        f"Could not check {posix_paths} in `{vm_name}` "
        f"(exit {result.exitstatus}): {result.content}"
    )


def read_file(vm_name, path):
    """Read the given file from the instance and return its contents as a string."""
    return multipass(
        "exec", vm_name, "--", "cat", Path(path).as_posix(), timeout=180
    ).content


def create_directory(vm_name, path):
    """
    Create directory inside VM.
    """

    return bool(
        multipass(
            "exec",
            vm_name,
            "--",
            "mkdir",
            "-p",
            f"{Path(path).as_posix()}",
        )
    )

def list_directory(vm_name, path, filter_pattern=None):
    """List files in the given directory inside the instance and return them as a list."""

    assert multipass("start", vm_name)
    result = multipass(
        "exec",
        vm_name,
        "--",
        "ls",
        "-1",
        Path(path).as_posix(),
        timeout=180,
    )
    files = result.content.splitlines() if result else []
    if filter_pattern is not None:
        regex = re.compile(filter_pattern)
        files = [f for f in files if regex.search(f)]
    return files


def write_file(vm_name, path, contents):
    """
    Write file inside VM.
    """

    return bool(
        multipass(
            "exec",
            vm_name,
            "--",
            "bash",
            "-c",
            rf"""echo '{contents}' > {Path(path).as_posix()}""",
        )
    )


def move_path(vm_name, src, dst):
    """
    Move path inside VM.
    """

    return bool(
        multipass(
            "exec", vm_name, "--", "mv", Path(
                src).as_posix(), Path(dst).as_posix()
        )
    )


def exec(name, *args, **kwargs):
    """Run the given command inside the instance."""
    return multipass("exec", name, "--", *args, **kwargs)


def shell(name):
    """
    Open an interactive shell in the instance.

    On Windows hosts, disable stdio buffering with `stdbuf` for better interactive
    behavior inside the Linux guest.
    """
    if sys.platform == "win32":
        # We have to disable buffering to get proper "interactive" shell
        # hence the `stdbuf` shenanigans.
        return multipass(
            "exec", name, "--", "stdbuf", "-oL", "-eL", "bash", "-i", interactive=True
        )
    else:
        # On Unix hosts, 'multipass shell' is fine.
        return multipass("shell", name, interactive=True)


def vm_exists(name):
    with multipass("list", "--format=json").json() as list_json:
        assert "list" in list_json, "`list` key not found in list json output!"
        return list_json.jq(f'[.list[] | select(.name == "{name}")] | any').first()


def delete_if_exists(name):
    """Best-effort deletion of an instance, if it still exists.

    Never raises, so it is safe to call from cleanup paths without masking the
    original failure.
    """
    with suppress(Exception):
        if vm_exists(name):
            logging.warning(f"Deleting leftover instance `{name}`")
            multipass("delete", name, "--force")


@contextmanager
def ensure_deleted_on_exit(name):
    """Delete the instance on context exit, if it still exists."""
    try:
        yield name
    finally:
        delete_if_exists(name)


def get_ram_size(name):
    """Return total RAM (in MiB) reported by /proc/meminfo inside the instance."""
    with multipass("exec", name, "--", "cat", "/proc/meminfo") as result:
        assert result, f"Failed: {result.content} ({result.exitstatus})"
        match = re.search(r"^MemTotal:\s+(\d+)\s+kB",
                          str(result), re.MULTILINE)
        assert match, f"No MemTotal in: {result.content}!"
        mem_kb = int(match.group(1))
        return mem_kb // 1024


def get_disk_size(name):
    """Return root filesystem size (in MiB) inside the instance."""
    with multipass("exec", name, "--", "df", "-m", "--output=size", "/") as result:
        assert result, f"Failed: {result.content} ({result.exitstatus})"
        _, blocks_1m = result.content.split()
        return int(blocks_1m.strip())


def get_core_count(name):
    """Return the number of CPU cores inside the instance."""
    with multipass("exec", name, "--", "nproc") as result:
        assert result, f"Failed: {result.content} ({result.exitstatus})"
        return int(result.content)


def get_cloudinit_instance_id(name):
    """
    Get cloud-init instance ID from VM.
    """
    assert path_exists(name, "/var/lib/cloud/data/instance-id")
    return read_file(name, "/var/lib/cloud/data/instance-id")


def get_boot_id(name):
    """
    Get boot ID from VM.
    """
    assert path_exists(name, "/proc/sys/kernel/random/boot_id")
    return read_file(name, "/proc/sys/kernel/random/boot_id")

def get_instance_metadata(name):
    """
    Get the backend metadata the daemon persists for an instance.
    """
    data_dir = Path(determine_data_dir())
    for db_dir in [data_dir, data_dir / "qemu"]:
        result = subprocess.run(
            sudo("cat", str(db_dir / "multipassd-vm-instances.json")),
            capture_output=True,
            text=True,
            check=False,
        )
        if result.returncode == 0:
            return json.loads(result.stdout)[name]["metadata"]
    raise FileNotFoundError(f"Cannot find the instance database under {data_dir}")

def get_default_interface_name(name):
    """
    Get default network interface of VM.
    """
    with multipass("exec", name, "--", "ip", "-o", "route", "get", "1") as result:
        assert result, f"Failed: {result.content} ({result.exitstatus})"
        # 1.0.0.0 via 192.168.35.1 dev br0 src 192.168.35.83 uid 1000 \    cache
        return result.content.split()[4].strip()


def get_mac_addr_of(name, interface_name):
    """
    Get MAC address of VM interface.
    """
    with multipass(
        "exec", name, "--", "cat", f"/sys/class/net/{interface_name}/address"
    ) as result:
        assert result, f"Failed: {result.content} ({result.exitstatus})"
        return str(result).strip()


@lru_cache(maxsize=None)
def get_multipass_version():
    """Return the CLI release version (MAJ.MIN.REV), for feature gating."""
    # Right after install, the CLI fails until multipassd creates its certs.
    with multipass("version", retry=getattr(cfg.retries, "version", 30)) as out:
        if not out:
            pytest.exit(f"ERROR: `multipass version` kept failing: {out.content}", returncode=1)
        cli_version, _ = parse_multipass_versions(out.content)
        return _release_version(cli_version)


def _release_version(full_version):
    """Parse the MAJ.MIN.REV release part of a full Multipass version string."""
    return version.parse(re.match(r"\d+\.\d+\.\d+", full_version).group())


def parse_multipass_versions(version_output):
    """Return the full CLI and daemon version strings from `multipass version`.

    Pre-release, build and platform suffixes are preserved, so different builds
    of the same release compare unequal. The daemon version is None when absent.
    """
    cli_match = re.search(
        r"^multipass\s*(\d+\.\d+\.\d+\S*)", version_output, re.MULTILINE
    )
    assert cli_match, f"Could not extract Multipass version from {version_output}!"

    daemon_line = re.search(r"^multipassd\b.*$", version_output, re.MULTILINE)
    daemon_match = re.search(
        r"^multipassd\s*(\d+\.\d+\.\d+\S*)", version_output, re.MULTILINE
    )
    assert not daemon_line or daemon_match, (
        f"Could not extract multipassd version from {version_output}!"
    )

    return cli_match.group(1), daemon_match.group(1) if daemon_match else None


def default_driver_name():
    """Return the default Multipass driver for the current host platform."""

    #
    # https://docs.python.org/3/library/sys.html#sys.platform
    #
    # +-------------------+----------------+
    # | System            | platform value |
    # +-------------------+----------------+
    # | AIX               | 'aix'          |
    # | Android           | 'android'      |
    # | Emscripten        | 'emscripten'   |
    # | iOS               | 'ios'          |
    # | Linux             | 'linux'        |
    # | macOS             | 'darwin'       |
    # | Windows           | 'win32'        |
    # | Windows/Cygwin    | 'cygwin'       |
    # | WASI              | 'wasi'         |
    # +-------------------+----------------+

    platform_driver_mappings = {"win32": "hyperv",
                                "linux": "qemu", "darwin": "qemu"}

    if sys.platform in platform_driver_mappings:
        return platform_driver_mappings[sys.platform]

    raise NotImplementedError(f"Unsupported platform: {sys.platform}")


def default_daemon_controller():
    """
    Get default daemon controller for platform.
    """

    controller_mappings = {
        "darwin": "launchd",
        "linux": "snap",
        "win32": "winsvc",
    }

    if sys.platform in controller_mappings:
        return controller_mappings[sys.platform]

    return "standalone"


def default_mount_gid():
    """Return default GID for mounted files inside the instance."""
    if sys.platform == "win32":
        return -2
    # Use gid of the user that's running the tests
    return os.getgid()


def default_mount_uid():
    """Return default UID for mounted files inside the instance."""
    if sys.platform == "win32":
        return -2
    # Use uid of the user that's running the tests
    return os.getuid()
