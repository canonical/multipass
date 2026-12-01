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

"""Multipass command line tests for the snapshot feature."""

import pytest

from cli.utilities import (
    TempDirectory,
    find_lineage,
    is_within_tolerance,
)

from cli.multipass import (
    build_snapshot_tree,
    collapse_to_snapshot_tree,
    default_mount_gid,
    default_mount_uid,
    delete_snapshot,
    get_core_count,
    get_ram_size,
    list_directory,
    mounts,
    multipass,
    path_exists,
    random_vm_name,
    read_file,
    snapshot_count,
    state,
    take_snapshot,
)


@pytest.mark.snapshot
@pytest.mark.usefixtures("multipassd_class_scoped")
class TestSnapshot:
    """Snapshot tests."""

    def test_take_snapshot_of_nonexistent_instance(self):
        """Verify that taking a snapshot of a non-existent instance fails with
        an appropriate error."""
        name = random_vm_name()
        assert f'instance "{name}" does not exist' in multipass(
            "snapshot", f"{name}")

    def test_try_restore_snapshot_of_nonexistent_instance(self):
        """Verify that restoring a snapshot for a non-existent instance fails
        with an appropriate error."""
        name = random_vm_name()
        assert f'instance "{name}" does not exist' in multipass(
            "restore", f"{name}.snapshot1"
        )

    def test_take_snapshot(self, instance):
        """Ensure that a snapshot can be successfully created for a newly
        launched instance."""

        assert snapshot_count(instance) == 0
        take_snapshot(instance, "snapshot1")
        assert snapshot_count(instance) == 1

    def test_take_snapshot_with_restart_on_running_instance(self, instance):
        """Ensure that '--restart' snapshots a running instance by stopping
        it, taking the snapshot, and automatically starting it back up."""

        assert state(instance) == "Running"
        assert snapshot_count(instance) == 0

        with multipass("snapshot", "--restart", "--name", "snapshot1", instance) as output:
            assert output.exitstatus == 0
            # The full workflow is reflected in the progress messages: the
            # instance is stopped, the snapshot is taken, and then the
            # instance is restarted.
            assert f"Stopping {instance}" in output
            assert "Taking snapshot" in output
            assert f"Restarting {instance}" in output
            assert f"Snapshot 'snapshot1' of '{instance}' created." in output

        assert snapshot_count(instance) == 1
        assert state(instance) == "Running"

    @pytest.mark.suspend
    def test_take_snapshot_with_restart_on_suspended_instance(self, instance):
        """Ensure that '--restart' snapshots a suspended instance by resuming
        it, stopping it, taking the snapshot, and automatically starting it
        back up."""

        assert multipass("suspend", instance)
        assert state(instance) == "Suspended"
        assert snapshot_count(instance) == 0

        with multipass("snapshot", "--restart", "--name", "snapshot1", instance) as output:
            assert output.exitstatus == 0
            # Resuming from suspend requires starting the instance before it
            # can be stopped, snapshotted, and restarted.
            assert f"Starting {instance}" in output
            assert f"Stopping {instance}" in output
            assert "Taking snapshot" in output
            assert f"Restarting {instance}" in output
            assert f"Snapshot 'snapshot1' of '{instance}' created." in output

        assert snapshot_count(instance) == 1
        assert state(instance) == "Running"

    def test_take_snapshot_name_conflict(self, instance):
        """Validate that attempting to create a snapshot with a duplicate name
        fails gracefully."""

        assert snapshot_count(instance) == 0
        take_snapshot(instance, "snapshot1")
        assert snapshot_count(instance) == 1

        with multipass("snapshot", instance, "--name", "snapshot1") as result:
            assert not result
            assert "Snapshot already exists" in result

        assert snapshot_count(instance) == 1

    def test_snapshot_restore_while_running(self, instance):
        """Ensure restoring a snapshot while the instance is running fails with
        a proper error message."""

        assert snapshot_count(instance) == 0
        take_snapshot(instance, "snapshot1")
        assert snapshot_count(instance) == 1
        assert state(instance) == "Stopped"

        assert multipass("start", instance)
        assert state(instance) == "Running"

        with multipass("restore", f"{instance}.snapshot1") as result:
            assert not result
            assert (
                "Multipass can only restore snapshots of stopped instances." in result
            )

    @pytest.mark.parametrize(
        "instance",
        [
            {"cpus": 1, "memory": "1G"},
        ],
        indirect=True,
    )
    def test_restore_snapshot_resources(self, instance):
        """Ensure restored resources are used when the instance starts."""

        assert multipass("stop", instance)
        original_cpus = multipass("get", f"local.{instance}.cpus")
        original_memory = multipass("get", f"local.{instance}.memory")
        assert original_cpus
        assert original_memory

        assert multipass(
            "snapshot",
            "--name",
            "original-resources",
            "--comment",
            "original resources",
            instance,
        )

        assert multipass("set", f"local.{instance}.cpus=2")
        assert multipass("set", f"local.{instance}.memory=3G")
        assert multipass("start", instance)
        assert get_core_count(instance) == 2
        assert is_within_tolerance(get_ram_size(instance), 3072)

        assert multipass("stop", instance)
        assert multipass(
            "restore", "--destructive", f"{instance}.original-resources"
        )
        assert multipass("get", f"local.{instance}.cpus") == original_cpus
        assert multipass("get", f"local.{instance}.memory") == original_memory

        assert multipass("start", instance)
        assert get_core_count(instance) == 1
        assert is_within_tolerance(get_ram_size(instance), 1024)

    def test_take_snapshot_linear_history(self, instance):
        """Verify that a linear chain of snapshots can be created, each
        referencing the correct parent."""

        assert snapshot_count(instance) == 0
        take_snapshot(instance, "snapshot1")
        assert snapshot_count(instance) == 1
        take_snapshot(instance, "snapshot2", "snapshot1")
        assert snapshot_count(instance) == 2
        take_snapshot(instance, "snapshot3", "snapshot2")
        assert snapshot_count(instance) == 3

    def test_take_snapshot_delete_linear_history(self, instance):
        """Confirm that deleting a snapshot in a linear history reduces the
        snapshot count appropriately."""

        assert snapshot_count(instance) == 0
        take_snapshot(instance, "snapshot1")
        assert snapshot_count(instance) == 1
        take_snapshot(instance, "snapshot2", "snapshot1")
        assert snapshot_count(instance) == 2
        take_snapshot(instance, "snapshot3", "snapshot2")
        assert snapshot_count(instance) == 3

        delete_snapshot(instance, "snapshot1")
        assert snapshot_count(instance) == 2

        with multipass(
            "info", "--format=json", "--snapshots", f"{instance}"
        ).json() as output:
            result = output.jq(f'.info["{instance}"].snapshots').first()
            expected_snapshot_tree = {
                "snapshot2": {
                    "snapshot3": {},
                },
            }
            assert collapse_to_snapshot_tree(result) == expected_snapshot_tree

    @pytest.mark.slow
    def test_take_snapshot_and_restore_linear(self, instance):
        """Test restoring each snapshot in a linear chain and verify file system
        state consistency after each restore."""

        assert snapshot_count(instance) == 0
        take_snapshot(instance, "snapshot1")
        assert snapshot_count(instance) == 1
        take_snapshot(instance, "snapshot2", "snapshot1")
        assert snapshot_count(instance) == 2
        take_snapshot(instance, "snapshot3", "snapshot2")
        assert snapshot_count(instance) == 3

        assert multipass("restore", f"{instance}.snapshot1", "--destructive")
        assert snapshot_count(instance) == 3

        assert path_exists(instance, "snapshot1")
        assert not path_exists(instance, "snapshot2")
        assert not path_exists(instance, "snapshot3")

        assert multipass("stop", instance)

        assert multipass("restore", f"{instance}.snapshot2", "--destructive")
        assert snapshot_count(instance) == 3

        assert path_exists(instance, "snapshot1")
        assert path_exists(instance, "snapshot2")
        assert not path_exists(instance, "snapshot3")

        assert multipass("stop", instance)

        assert multipass("restore", f"{instance}.snapshot3", "--destructive")
        assert snapshot_count(instance) == 3

        assert path_exists(instance, "snapshot1")
        assert path_exists(instance, "snapshot2")
        assert path_exists(instance, "snapshot3")

        assert multipass("stop", instance)

    @pytest.mark.slow
    def test_take_snapshot_and_restore_branched(self, instance):
        """Tests snapshot creation and restoration in a Multipass VM.

        Launches a VM, takes a chain of three snapshots, then restores each one
        destructively and verifies file presence and snapshot consistency at
        each step.
        """

        assert snapshot_count(instance) == 0

        # Snapshot tree structure to build
        snapshot_tree = {
            "snapshot1": {
                "snapshot2a": {
                    "snapshot3a": {},
                },
            },
        }

        build_snapshot_tree(instance, snapshot_tree)
        assert snapshot_count(instance) == 3

        assert multipass("restore", f"{instance}.snapshot1", "--destructive")
        assert snapshot_count(instance) == 3

        assert path_exists(instance, "snapshot1")
        assert not path_exists(instance, "snapshot2a")
        assert not path_exists(instance, "snapshot3a")

        assert multipass("stop", instance)

        assert multipass("restore", f"{instance}.snapshot2a", "--destructive")
        assert snapshot_count(instance) == 3

        assert path_exists(instance, "snapshot1")
        assert path_exists(instance, "snapshot2a")
        assert not path_exists(instance, "snapshot3a")

        assert multipass("stop", instance)

        take_snapshot(instance, "snapshot3b", "snapshot2a")
        assert snapshot_count(instance) == 4

        assert path_exists(instance, "snapshot1")
        assert path_exists(instance, "snapshot3b")

        assert multipass("stop", instance)

        assert multipass("restore", f"{instance}.snapshot1", "--destructive")
        take_snapshot(instance, "snapshot2b", "snapshot1")
        assert snapshot_count(instance) == 5

    @pytest.mark.slow  # I mean it.
    def test_take_snapshot_delete_branched(self, instance):
        """
        Tests snapshot branching and hierarchy preservation in a Multipass VM.

        This test launches a VM, creates an initial snapshot, and then repeatedly
        restores earlier snapshots to create left and right branches—forming a
        binary-style snapshot tree. Each node spawns two child snapshots via
        destructive restore + snapshot.
        """
        assert snapshot_count(instance) == 0

        # Snapshot tree structure to build
        snapshot_tree = {
            "snapshot1": {
                "snapshot2a": {
                    "snapshot3a": {},
                    "snapshot3b": {},
                },
                "snapshot2b": {
                    "snapshot4a": {},
                    "snapshot4b": {
                        "snapshot5a": {},
                        "snapshot5b": {},
                    },
                },
            },
        }

        build_snapshot_tree(instance, snapshot_tree)
        assert snapshot_count(instance) == 9

        # Delete the common ancestor
        delete_snapshot(instance, "snapshot1")
        assert snapshot_count(instance) == 8

        assert multipass("restore", f"{instance}.snapshot5b", "--destructive")

        # We'll expect all checkpoint files to exist
        lineage = find_lineage(snapshot_tree, "snapshot5b")
        for ancestor in lineage:
            assert path_exists(instance, f"{ancestor}")

        assert multipass("stop", instance)

        with multipass(
            "info", "--format=json", "--snapshots", instance
        ).json() as output:
            result = output.jq(f'.info["{instance}"].snapshots').first()
            expected_snapshot_tree = {
                "snapshot2a": {
                    "snapshot3a": {},
                    "snapshot3b": {},
                },
                "snapshot2b": {
                    "snapshot4a": {},
                    "snapshot4b": {
                        "snapshot5a": {},
                        "snapshot5b": {},
                    },
                },
            }
            assert collapse_to_snapshot_tree(result) == expected_snapshot_tree

        delete_snapshot(instance, "snapshot4b")
        assert snapshot_count(instance) == 7

        with multipass(
            "info", "--format=json", "--snapshots", f"{instance}"
        ).json() as output:
            result = output.jq(f'.info["{instance}"].snapshots').first()
            expected_snapshot_tree = {
                "snapshot2a": {
                    "snapshot3a": {},
                    "snapshot3b": {},
                },
                "snapshot2b": {
                    "snapshot4a": {},
                    "snapshot5a": {},
                    "snapshot5b": {},
                },
            }
            assert collapse_to_snapshot_tree(result) == expected_snapshot_tree

        delete_snapshot(instance, "snapshot2a")
        assert snapshot_count(instance) == 6

        with multipass(
            "info", "--format=json", "--snapshots", f"{instance}"
        ).json() as output:
            result = output.jq(f'.info["{instance}"].snapshots').first()
            expected_snapshot_tree = {
                "snapshot3a": {},
                "snapshot3b": {},
                "snapshot2b": {
                    "snapshot4a": {},
                    "snapshot5a": {},
                    "snapshot5b": {},
                },
            }
            assert collapse_to_snapshot_tree(result) == expected_snapshot_tree

        delete_snapshot(instance, "snapshot2b")
        assert snapshot_count(instance) == 5

        with multipass(
            "info", "--format=json", "--snapshots", f"{instance}"
        ).json() as output:
            result = output.jq(f'.info["{instance}"].snapshots').first()
            expected_snapshot_tree = {
                "snapshot3a": {},
                "snapshot3b": {},
                "snapshot4a": {},
                "snapshot5a": {},
                "snapshot5b": {},
            }
            assert collapse_to_snapshot_tree(result) == expected_snapshot_tree

    @pytest.mark.slow  # I mean it.
    def test_take_snapshot_name_tbd(self, instance):
        """
        Test snapshot forward merging.

        Given snapshot a -> b -> c, and snapshot "b" being deleted, snapshot b
        should be merged into snapshot "c", and its other children, if any. The
        test confirmst that it is the case.
        """
        assert snapshot_count(instance) == 0

        # Snapshot tree structure to build
        snapshot_tree = {
            "snapshot0": {
                "snapshot1": {
                    "snapshot2": {
                        "snapshot3": {},
                        "snapshot2b": {}
                    },
                    "snapshot1b": {}
                }
            }
        }

        build_snapshot_tree(instance, snapshot_tree)
        assert snapshot_count(instance) == 6

        # Delete snapshot 2 so snapshot3 and 2b would be orphaned. We expect
        # snapshot 3 and 2b contain snapshot2's delta, and snapshot1 unaltered.
        delete_snapshot(instance, "snapshot2")

        with multipass(
            "info", "--format=json", "--snapshots", f"{instance}"
        ).json() as output:
            result = output.jq(f'.info["{instance}"].snapshots').first()
            expected_snapshot_tree = {
                "snapshot0": {
                    "snapshot1": {
                        "snapshot3": {},
                        "snapshot2b": {},
                        "snapshot1b": {}
                    }
                }
            }
            assert collapse_to_snapshot_tree(result) == expected_snapshot_tree

        assert multipass("stop", instance)
        assert multipass("restore", f"{instance}.snapshot0", "--destructive")
        assert list_directory(instance, ".", "snapshot.*") == ["snapshot0"]

        assert multipass("stop", instance)
        assert multipass("restore", f"{instance}.snapshot1", "--destructive")
        assert list_directory(
            instance, ".", "snapshot.*") == ["snapshot0", "snapshot1"]

        assert multipass("stop", instance)
        assert multipass("restore", f"{instance}.snapshot1b", "--destructive")
        assert list_directory(
            instance, ".", "snapshot.*") == ["snapshot0", "snapshot1", "snapshot1b"]

        assert multipass("stop", instance)
        assert multipass("restore", f"{instance}.snapshot3", "--destructive")
        assert list_directory(
            instance, ".", "snapshot.*") == ["snapshot0", "snapshot1", "snapshot2",  "snapshot3"]

        assert multipass("stop", instance)
        assert multipass("restore", f"{instance}.snapshot2b", "--destructive")
        assert list_directory(
            instance, ".", "snapshot.*") == ["snapshot0", "snapshot1", "snapshot2",  "snapshot2b"]


@pytest.mark.snapshot
@pytest.mark.mount
@pytest.mark.parametrize("mount_type", ["classic", "native"])
@pytest.mark.usefixtures("multipassd", "windows_privileged_mounts")
class TestSnapshotMounts:
    """Snapshot restore tests involving mounts."""

    def test_restore_snapshot_mounts(self, instance, mount_type):
        """Ensure restoring a snapshot keeps unchanged mounts, reverts changed
        mounts, restores removed mounts, and drops mounts added later."""
        with (
            TempDirectory() as src_kept,
            TempDirectory() as src_v1,
            TempDirectory() as src_v2,
            TempDirectory() as src_removed,
            TempDirectory() as src_added,
        ):
            (src_kept / "marker.txt").write_text("kept\n")
            (src_v1 / "marker.txt").write_text("v1\n")
            (src_v2 / "marker.txt").write_text("v2\n")
            (src_removed / "marker.txt").write_text("removed\n")
            (src_added / "marker.txt").write_text("added\n")

            target_kept = "/tmp/snap-kept"
            target_changed = "/tmp/snap-changed"
            target_removed = "/tmp/snap-removed"
            target_added = "/tmp/snap-added"

            def mount_entry(src):
                return {
                    "gid_mappings": [f"{default_mount_gid()}:default"],
                    "source_path": str(src),
                    "uid_mappings": [f"{default_mount_uid()}:default"],
                }

            assert multipass("stop", instance)

            assert multipass(
                "mount", "--type", mount_type, str(src_kept), f"{instance}:{target_kept}"
            )
            assert multipass(
                "mount", "--type", mount_type, str(src_v1), f"{instance}:{target_changed}"
            )
            assert multipass(
                "mount", "--type", mount_type, str(src_removed), f"{instance}:{target_removed}"
            )

            expected_snapshot_mounts = {
                target_kept: mount_entry(src_kept),
                target_changed: mount_entry(src_v1),
                target_removed: mount_entry(src_removed),
            }
            assert mounts(instance) == expected_snapshot_mounts

            assert multipass("snapshot", "--name", "with-mounts", instance)

            # Mutate mounts after the snapshot: remove one, change one, add a new one.
            assert multipass("unmount", f"{instance}:{target_removed}")
            assert multipass("unmount", f"{instance}:{target_changed}")
            assert multipass(
                "mount", "--type", mount_type, str(src_v2), f"{instance}:{target_changed}"
            )
            assert multipass(
                "mount", "--type", mount_type, str(src_added), f"{instance}:{target_added}"
            )

            assert mounts(instance) == {
                target_kept: mount_entry(src_kept),
                target_changed: mount_entry(src_v2),
                target_added: mount_entry(src_added),
            }

            assert multipass("restore", "--destructive", f"{instance}.with-mounts")
            assert mounts(instance) == expected_snapshot_mounts

            assert multipass("start", instance)
            assert mounts(instance) == expected_snapshot_mounts

            assert read_file(instance, f"{target_kept}/marker.txt") == "kept"
            assert read_file(instance, f"{target_changed}/marker.txt") == "v1"
            assert read_file(instance, f"{target_removed}/marker.txt") == "removed"
            assert not path_exists(instance, f"{target_added}/marker.txt")

            assert multipass("unmount", instance)
            assert mounts(instance) == {}
