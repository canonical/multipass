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

"""Multipass command line tests for the `mount` feature."""

import os
from pathlib import Path
from contextlib import contextmanager

import pexpect
import pytest

from cli.utilities import TempDirectory, retry

from cli.config import cfg

from cli.multipass import (
    multipass,
    mounts,
    default_mount_uid,
    default_mount_gid,
    write_file,
    create_directory,
    path_exists,
    read_file,
    move_path,
    validate_list_output,
    requires_multipass,
)


@contextmanager
def src_to_dst(src_path):
    class PosixStrPath(Path):
        """To ensure that VM paths are stringified as POSIX paths."""

        def __str__(self):
            # Calling as_posix() from self leads to recursion since it depends
            # on __str__
            return Path(self).as_posix()

    yield PosixStrPath("/home") / "ubuntu" / src_path.name


MOTD_HEADER = "Folders mounted from your host by Multipass:"


def expected_motd_line(target, source):
    """The line we expect the MOTD to include in order to list a mount."""
    return f" * {target} (from {source})"


def login_motd(name):
    """
    Return what an instance shell prints before its first prompt (e.g. the MOTD).
    """
    # not shell(), which does not log in on Windows, so it shows no MOTD there
    with multipass("shell", name, interactive=True) as vm_shell:
        vm_shell.expect(r"ubuntu@.*:.*\$", timeout=30)
        motd = vm_shell.before
        vm_shell.sendline("exit")
        vm_shell.expect(pexpect.EOF)

    # Unix spawns have no encoding, so they produce bytes
    return motd.decode("utf-8", errors="replace") if isinstance(motd, bytes) else motd


# todo: test custom uid/gid maps


@pytest.mark.mount
@pytest.mark.parametrize("mount_type", ["classic", "native"])
@pytest.mark.usefixtures("multipassd", "windows_privileged_mounts")
class TestMount:
    """Virtual machine mount tests."""

    @pytest.mark.parametrize("unmount_cmd", ["unmount", "umount"])
    def test_mount(self, instance, mount_type, unmount_cmd):
        with TempDirectory() as mount_src, src_to_dst(mount_src) as mount_dst:
            if mount_type == "native":
                assert multipass("stop", instance)

            assert multipass("mount", "--type", mount_type, str(mount_src), instance)
            assert multipass("start", instance)

            assert mounts(instance) == {
                str(mount_dst): {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                }
            }

            assert path_exists(instance, mount_dst)

            # LXD cannot hot-unmount.
            if cfg.driver == "lxd":
                assert multipass("stop", instance)

            assert multipass(unmount_cmd, instance)
            assert mounts(instance) == {}

    @requires_multipass(">=1.18")
    def test_mount_listed_in_motd(self, instance, mount_type):
        with TempDirectory() as mount_src, src_to_dst(mount_src) as mount_dst:
            if mount_type == "native":
                assert multipass("stop", instance)

            assert multipass("mount", "--type", mount_type, str(mount_src), instance)
            assert multipass("start", instance)

            motd = login_motd(instance)
            assert MOTD_HEADER in motd
            assert expected_motd_line(mount_dst, mount_src) in motd

            assert multipass("unmount", instance)

    @requires_multipass(">=1.18")
    def test_unmounted_folder_leaves_motd(self, instance, mount_type):
        with TempDirectory() as mount_src:
            if mount_type == "native":
                assert multipass("stop", instance)

            assert multipass("mount", "--type", mount_type, str(mount_src), instance)
            assert multipass("start", instance)
            assert MOTD_HEADER in login_motd(instance)

            assert multipass("unmount", instance)

            fresh_motd = login_motd(instance)
            assert MOTD_HEADER not in fresh_motd
            assert str(mount_src) not in fresh_motd

    @requires_multipass(">=1.18")
    def test_motd_lists_mounts_in_order(self, instance, mount_type):
        with TempDirectory() as mount_src_a, TempDirectory() as mount_src_b:
            target_a = "/tmp/motd-a"
            target_b = "/tmp/motd-b"
            instance_target_a = f"{instance}:{target_a}"
            instance_target_b = f"{instance}:{target_b}"

            if mount_type == "native":
                assert multipass("stop", instance)

            # mount in reverse alphabetical order, to ensure that doesn't affect the MOTD
            assert multipass("mount", "--type", mount_type, str(mount_src_b), instance_target_b)
            assert multipass("mount", "--type", mount_type, str(mount_src_a), instance_target_a)
            assert multipass("start", instance)

            motd = login_motd(instance)
            line_a = expected_motd_line(target_a, mount_src_a)
            line_b = expected_motd_line(target_b, mount_src_b)

            assert line_a in motd
            assert line_b in motd
            assert motd.index(line_a) < motd.index(line_b)

            assert multipass("unmount", instance)

            motd = login_motd(instance)
            assert MOTD_HEADER not in motd
            assert line_a not in motd
            assert line_b not in motd

    def test_mount_to_specific_target(self, instance, mount_type):
        with TempDirectory() as mount_src:
            if mount_type == "native":
                assert multipass("stop", instance)

            custom_target_path = "/tmp/target-mount-path"

            assert multipass(
                "mount",
                "--type",
                mount_type,
                str(mount_src),
                f"{instance}:{custom_target_path}",
            )
            assert multipass("start", instance)

            assert mounts(instance) == {
                custom_target_path: {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                }
            }

            assert path_exists(instance, custom_target_path)

            # LXD cannot hot-unmount.
            if cfg.driver == "lxd":
                assert multipass("stop", instance)

            assert multipass("unmount", instance)
            assert mounts(instance) == {}

    def test_mount_same_src_again(self, instance, mount_type):
        with TempDirectory() as mount_src:
            if mount_type == "native":
                assert multipass("stop", instance)

            custom_target_path_1 = "/tmp/target-mount-path-1"
            custom_target_path_2 = "/tmp/target-mount-path-2"
            custom_target_path_3 = "/tmp/target-mount-path-3"

            assert multipass(
                "mount",
                "--type",
                mount_type,
                str(mount_src),
                f"{instance}:{custom_target_path_1}",
            )

            assert multipass(
                "mount",
                "--type",
                mount_type,
                str(mount_src),
                f"{instance}:{custom_target_path_2}",
            )

            assert multipass(
                "mount",
                "--type",
                mount_type,
                str(mount_src),
                f"{instance}:{custom_target_path_3}",
            )

            assert multipass("start", instance)

            assert mounts(instance) == {
                custom_target_path_1: {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                },
                custom_target_path_2: {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                },
                custom_target_path_3: {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                },
            }

            assert path_exists(instance, custom_target_path_1)
            assert path_exists(instance, custom_target_path_2)
            assert path_exists(instance, custom_target_path_3)

            # LXD cannot hot-unmount.
            if cfg.driver == "lxd":
                assert multipass("stop", instance)

            assert multipass("unmount", instance)
            assert mounts(instance) == {}

    def test_mount_multiple(self, instance, mount_type):
        with (
            TempDirectory() as mount_src1,
            src_to_dst(mount_src1) as mount_dst1,
            TempDirectory() as mount_src2,
            src_to_dst(mount_src2) as mount_dst2,
        ):
            if mount_type == "native":
                assert multipass("stop", instance)

            assert multipass("mount", "--type", mount_type, str(mount_src1), instance)
            assert multipass("mount", "--type", mount_type, str(mount_src2), instance)
            assert multipass("start", instance)

            assert mounts(instance) == {
                str(mount_dst1): {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src1),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                },
                str(mount_dst2): {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src2),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                },
            }
            validate_list_output(instance, {"mounts": 2})

            assert path_exists(instance, mount_dst1)
            assert path_exists(instance, mount_dst2)

            # LXD cannot hot-unmount.
            if cfg.driver == "lxd":
                assert multipass("stop", instance)

            assert multipass(
                "unmount",
                f"{instance}:{str(mount_dst1)}",
            )

            assert mounts(instance) == {
                str(mount_dst2): {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src2),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                },
            }
            validate_list_output(instance, {"mounts": 1})

            assert multipass(
                "unmount",
                f"{instance}:{str(mount_dst2)}",
            )

            assert mounts(instance) == {}
            validate_list_output(instance, {"mounts": 0})

            # FIXME: Right now the mount folder is not removed after umount.
            # assert not multipass(
            #     "exec", instance, "--", "ls", f"/home/ubuntu/{mount_dir1.name}"
            # )

            # assert not multipass(
            #     "exec", instance, "--", "ls", f"/home/ubuntu/{mount_dir2.name}"
            # )

    @pytest.mark.parametrize("restart_type", ["vm", "daemon"])
    @pytest.mark.xfail(reason="Known bug: classic mounts might not be present after a reboot", strict=False)
    def test_mount_restart(self, multipassd, instance, mount_type, restart_type):
        with TempDirectory() as mount_src, src_to_dst(mount_src) as mount_dst:
            if mount_type == "native":
                assert multipass("stop", instance)

            assert multipass("mount", "--type", mount_type, str(mount_src), instance)
            assert multipass("start", instance)

            assert mounts(instance) == {
                str(mount_dst): {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                }
            }

            assert path_exists(instance, mount_dst)
            assert write_file(instance, mount_dst / "test_file.txt", "mount doom")
            assert path_exists(instance, mount_dst / "test_file.txt")
            assert (mount_src / "test_file.txt").read_text() == "mount doom\n"

            if restart_type == "daemon":
                multipassd.restart()
            elif restart_type == "vm":
                assert multipass("restart", instance)
            else:
                pytest.fail(f"Unknown restart type {restart_type}")

            # The instance should be auto-started by the daemon after restart.
            # We're doing this to just to wait until it does.

            assert multipass("start", instance)

            expected_mounts = {
                str(mount_dst): {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                }
            }

            @retry(retries=10, delay=5.0)
            def mounts_check_with_retry():
                # This part is indeterministic. Rely on retry logic for now.
                return mounts(instance) == expected_mounts

            from cli.multipass import debug_interactive_shell

            # We can't assert this yet.
            if not mounts_check_with_retry():
                debug_interactive_shell(instance)
                assert mounts_check_with_retry(), f"{mounts(instance)} != {expected_mounts}"
            assert mounts_check_with_retry(), f"{mounts(instance)} != {expected_mounts}"


            assert path_exists(instance, mount_dst)
            assert path_exists(instance, mount_dst / "test_file.txt")
            assert read_file(instance, mount_dst / "test_file.txt") == "mount doom"

            # LXD cannot hot-unmount.
            if cfg.driver == "lxd":
                assert multipass("stop", instance)

            assert multipass("unmount", instance)

            assert mounts(instance) == {}

            # FIXME: Right now the mount folder is not removed after umount.
            # assert not multipass(
            #     "exec", instance, "--", "ls", f"/home/ubuntu/{mount_dir.name}"
            # )

    def test_mount_modify(self, instance, mount_type):
        with TempDirectory() as mount_src, src_to_dst(mount_src) as mount_dst:
            if mount_type == "native":
                assert multipass("stop", instance)

            assert multipass("mount", "--type", mount_type, str(mount_src), instance)
            assert multipass("start", instance)

            assert mounts(instance) == {
                str(mount_dst): {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                }
            }

            subdir = Path("subdir1") / "subdir2" / "subdir3"

            assert path_exists(instance, mount_dst)
            assert write_file(instance, mount_dst / "file1.txt", "hello there")
            assert create_directory(instance, mount_dst / subdir)
            assert write_file(instance, mount_dst / subdir / "file2.txt", "hello there")

            # Verify that created files exits in host
            expected_subdir = mount_src / subdir
            expected_file1 = mount_src / "file1.txt"
            expected_file2 = expected_subdir / "file2.txt"
            assert expected_file1.read_text() == "hello there\n"
            assert expected_file2.read_text() == "hello there\n"

            # Remove the files from host side
            expected_file1.unlink()
            assert not expected_file1.exists()
            expected_file2.unlink()
            assert not expected_file2.exists()
            expected_subdir.rmdir()
            assert not expected_subdir.exists()

            # verify that they are no longer present in the guest
            assert not path_exists(instance, expected_file1)
            assert not path_exists(instance, expected_file2)
            assert not path_exists(instance, expected_subdir)

            # LXD cannot hot-unmount.
            if cfg.driver == "lxd":
                assert multipass("stop", instance)

            assert multipass("unmount", instance)
            assert mounts(instance) == {}
            # NOTE: For some reason, this assert fails where it works fine
            # for other tests. The only difference I could tell is this test
            # does some I/O on top of mount.
            # assert not multipass(
            #     "exec", instance, "--", "ls", str(instance_target_path)
            # )

    def test_mount_rename(self, instance, mount_type):
        with TempDirectory() as mount_src, src_to_dst(mount_src) as mount_dst:
            if mount_type == "native":
                assert multipass("stop", instance)

            assert multipass("mount", "--type", mount_type, str(mount_src), instance)
            assert multipass("start", instance)

            assert mounts(instance) == {
                str(mount_dst): {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                }
            }

            subdir = Path("subdir1") / "subdir2" / "subdir3"

            assert path_exists(instance, mount_dst)
            assert write_file(instance, mount_dst / "file1.txt", "hello there")
            assert create_directory(instance, mount_dst / subdir)
            assert write_file(instance, mount_dst / subdir / "file2.txt", "hello there")

            assert move_path(
                instance,
                mount_dst / subdir / "file2.txt",
                mount_dst / subdir / "file2_moved.txt",
            )

            assert not path_exists(instance, mount_dst / subdir / "file2.txt")
            assert path_exists(instance, mount_dst / subdir / "file2_moved.txt")

            assert move_path(
                instance, mount_dst / "subdir1", mount_dst / "subdir1_moved"
            )

            assert not path_exists(instance, mount_dst / subdir)
            assert not path_exists(instance, mount_dst / subdir / "file2.txt")
            assert path_exists(instance, mount_dst / "file1.txt")
            assert path_exists(instance, mount_dst / "subdir1_moved")
            assert path_exists(
                instance,
                mount_dst
                / "subdir1_moved"
                / "subdir2"
                / "subdir3"
                / "file2_moved.txt",
            )

            # LXD cannot hot-unmount.
            if cfg.driver == "lxd":
                assert multipass("stop", instance)

            assert multipass("unmount", instance)
            assert mounts(instance) == {}
            # NOTE: For some reason, this assert fails where it works fine
            # for other tests. The only difference I could tell is this test
            # does some I/O on top of mount.
            # assert not multipass(
            #     "exec", instance, "--", "ls", str(instance_target_path)
            # )

    def test_mount_readonly(self, instance, mount_type):
        with TempDirectory() as mount_src, src_to_dst(mount_src) as mount_dst:
            os.chmod(mount_src, 0o444)

            if mount_type == "native":
                assert multipass("stop", instance)

            assert multipass("mount", "--type", mount_type, str(mount_src), instance)
            assert multipass("start", instance)

            assert mounts(instance) == {
                str(mount_dst): {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                }
            }

            subdir = Path("subdir1") / "subdir2" / "subdir3"

            # Native mounts shouldn't allow write to read-only targets.
            # At least it's the case with the QEMU native mounts.
            cannot_write = mount_type == "native"

            assert path_exists(instance, mount_dst)

            assert (
                write_file(instance, mount_dst / "file1.txt", "hello there")
                or cannot_write
            )

            assert create_directory(instance, mount_dst / subdir) or cannot_write

            assert (
                write_file(instance, mount_dst / subdir / "file2.txt", "hello there")
                or cannot_write
            )

            # verify that they are present in the guest
            assert path_exists(instance, mount_dst / "file1.txt") or cannot_write
            assert path_exists(instance, mount_dst / subdir) or cannot_write
            assert (
                path_exists(instance, mount_dst / subdir / "file2.txt") or cannot_write
            )

            # LXD cannot hot-unmount.
            if cfg.driver == "lxd":
                assert multipass("stop", instance)

            assert multipass("unmount", instance)
            assert mounts(instance) == {}
            # NOTE: For some reason, this assert fails where it works fine
            # for other tests. The only difference I could tell is this test
            # does some I/O on top of mount.
            # assert not multipass(
            #     "exec", instance, "--", "ls", str(instance_target_path)
            # )

    def test_mount_target_already_in_use(self, instance, mount_type):
        with TempDirectory() as mount_src1, TempDirectory() as mount_src2:
            target = "/tmp/dup-target"
            if mount_type == "native":
                assert multipass("stop", instance)

            assert multipass(
                "mount", "--type", mount_type, str(mount_src1), f"{instance}:{target}"
            )
            with multipass(
                "mount", "--type", mount_type, str(mount_src2), f"{instance}:{target}"
            ) as result:
                assert not result
                assert f'"{target}" is already mounted in \'{instance}\'' in result

            assert mounts(instance) == {
                target: {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src1),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                }
            }

            assert multipass("unmount", instance)
            assert mounts(instance) == {}

    def test_unmount_nonexistent_target(self, instance, mount_type):
        target = "/tmp/not-mounted"
        with multipass("unmount", f"{instance}:{target}") as result:
            assert not result
            assert f'path "{target}" is not mounted in \'{instance}\'' in result

    def test_mount_nonexistent_source(self, instance, mount_type):
        with TempDirectory() as parent:
            missing = parent / "does-not-exist"
            with multipass(
                "mount", "--type", mount_type, str(missing), instance
            ) as result:
                assert not result
                assert f'Source path "{missing}" does not exist' in result
            assert mounts(instance) == {}

    def test_mount_survives_stop_start(self, instance, mount_type):
        with TempDirectory() as mount_src, src_to_dst(mount_src) as mount_dst:
            if mount_type == "native":
                assert multipass("stop", instance)

            assert multipass("mount", "--type", mount_type, str(mount_src), instance)
            assert multipass("start", instance)

            expected_mounts = {
                str(mount_dst): {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                }
            }
            assert mounts(instance) == expected_mounts
            assert write_file(instance, mount_dst / "test.txt", "before stop")

            assert multipass("stop", instance)
            assert mounts(instance) == expected_mounts

            assert multipass("start", instance)
            assert mounts(instance) == expected_mounts
            assert read_file(instance, mount_dst / "test.txt") == "before stop"

            if cfg.driver == "lxd":
                assert multipass("stop", instance)

            assert multipass("unmount", instance)
            assert mounts(instance) == {}

    def test_mount_and_unmount_while_stopped(self, instance, mount_type):
        assert multipass("stop", instance)

        with TempDirectory() as mount_src, src_to_dst(mount_src) as mount_dst:
            assert multipass("mount", "--type", mount_type, str(mount_src), instance)
            assert mounts(instance) == {
                str(mount_dst): {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(mount_src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                }
            }

            assert multipass("unmount", f"{instance}:{mount_dst}")
            assert mounts(instance) == {}

        # Host source directory is now gone; starting the instance should still succeed.
        assert multipass("start", instance)
        assert mounts(instance) == {}

    @requires_multipass(">=1.18")
    def test_mount_missing_source_kept_and_recovers(self, instance, mount_type):
        if mount_type == "native" and cfg.driver == "qemu":
            pytest.skip("QEMU refuses to boot when an existing -fsdev host path is missing")

        with TempDirectory() as parent:
            mount_src = parent / "ephemeral"
            mount_src.mkdir()
            with src_to_dst(mount_src) as mount_dst:
                assert multipass("stop", instance)
                assert multipass("mount", "--type", mount_type, str(mount_src), instance)

                mount_src.rmdir()
                assert multipass("start", instance)

                current_mounts = mounts(instance)
                assert str(mount_dst) in current_mounts
                assert "does not exist" in current_mounts[str(mount_dst)].get("error", "")
                assert "(failed:" in multipass("info", instance)

                mount_src.mkdir()
                (mount_src / "recovered.txt").write_text("back\n")
                assert multipass("stop", instance)
                assert multipass("start", instance)

                assert mounts(instance) == {
                    str(mount_dst): {
                        "gid_mappings": [f"{default_mount_gid()}:default"],
                        "source_path": str(mount_src),
                        "uid_mappings": [f"{default_mount_uid()}:default"],
                    }
                }
                assert read_file(instance, mount_dst / "recovered.txt") == "back"

                if cfg.driver == "lxd":
                    assert multipass("stop", instance)

                assert multipass("unmount", instance)
                assert mounts(instance) == {}

    @requires_multipass(">=1.18")
    def test_mount_missing_source_survives_daemon_restart(
        self, multipassd, instance, mount_type
    ):
        with TempDirectory() as parent:
            mount_src = parent / "ephemeral"
            mount_src.mkdir()
            with src_to_dst(mount_src) as mount_dst:
                assert multipass("stop", instance)
                assert multipass("mount", "--type", mount_type, str(mount_src), instance)

                mount_src.rmdir()
                multipassd.restart()

                current_mounts = mounts(instance)
                assert str(mount_dst) in current_mounts
                assert "does not exist" in current_mounts[str(mount_dst)].get("error", "")

                mount_src.mkdir()
                (mount_src / "recovered.txt").write_text("back\n")
                assert multipass("start", instance)

                assert mounts(instance) == {
                    str(mount_dst): {
                        "gid_mappings": [f"{default_mount_gid()}:default"],
                        "source_path": str(mount_src),
                        "uid_mappings": [f"{default_mount_uid()}:default"],
                    }
                }
                assert read_file(instance, mount_dst / "recovered.txt") == "back"

                if cfg.driver == "lxd":
                    assert multipass("stop", instance)

                assert multipass("unmount", f"{instance}:{mount_dst}")
                assert mounts(instance) == {}


@pytest.fixture
def require_qemu():
    if cfg.driver != "qemu":
        pytest.skip("Only QEMU native mounts require a stopped instance")


@pytest.mark.mount
@pytest.mark.parametrize("mount_type", ["native"])
@pytest.mark.usefixtures("require_qemu", "multipassd")
class TestQemuNativeMount:
    """QEMU-specific native mount tests."""

    def test_native_mount_requires_stopped_vm(self, instance, mount_type):
        with TempDirectory() as mount_src:
            with multipass(
                "mount", "--type", mount_type, str(mount_src), instance
            ) as result:
                assert not result
                assert (
                    f"Please stop the instance {instance} before attempting native mounts."
                    in result
                )
            assert mounts(instance) == {}
