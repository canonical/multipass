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

"""Unit tests ensuring the upgrade suite's verify run selects the same scenarios as its seed run."""

import json
from types import SimpleNamespace

import pytest

from cli.config import cfg
from upgrade import conftest as upgrade

pytest_plugins = ["pytester"]


class FakeItem:
    def __init__(self, scenario=None):
        self.marks = {}
        if scenario is not None:
            self.marks["scenario"] = SimpleNamespace(args=(scenario,))

    def get_closest_marker(self, name):
        return self.marks.get(name)


@pytest.fixture
def manifest(tmp_path, monkeypatch):
    path = tmp_path / "manifest.json"
    monkeypatch.setattr(cfg.upgrade, "manifest", str(path), raising=False)
    monkeypatch.setattr(cfg, "driver", "qemu", raising=False)
    monkeypatch.setattr(cfg, "daemon_controller", "snap", raising=False)
    return path


def make_config():
    deselected = []
    hook = SimpleNamespace(pytest_deselected=lambda items: deselected.extend(items))
    return SimpleNamespace(cache=None, hook=hook), deselected


@pytest.fixture
def upgrade_hooks(pytester, manifest):
    pytester.makeconftest("""
        from upgrade.conftest import (
            pytest_collection_finish,
            pytest_collection_modifyitems,
            pytest_sessionfinish,
        )
    """)
    return pytester


@pytest.fixture
def upgrade_session(upgrade_hooks):
    upgrade_hooks.makepyfile("""
        import pytest

        @pytest.mark.seed
        @pytest.mark.scenario("upg-skipped")
        @pytest.mark.skip(reason="unsupported feature")
        def test_seed():
            pass

        @pytest.mark.verify
        @pytest.mark.scenario("upg-skipped")
        def test_verify():
            pass
    """)
    return upgrade_hooks


def test_verify_runs_only_scenarios_seeded_by_this_shard(upgrade_hooks):
    upgrade_hooks.makepyfile("""
        import pytest

        @pytest.mark.parametrize("name", [
            pytest.param("a", marks=pytest.mark.scenario("upg-a")),
            pytest.param("b", marks=pytest.mark.scenario("upg-b")),
        ])
        class TestUpgrade:
            @pytest.mark.seed
            def test_seed(self, name):
                pass

            @pytest.mark.verify
            def test_verify(self, name):
                pass
    """)
    seed = upgrade_hooks.runpytest(
        "-v", "-m", "seed", "--splits=2", "--group=1", "--splitting-algorithm=least_duration"
    )
    seed.assert_outcomes(passed=1)
    assert "test_seed[a] PASSED" in seed.stdout.str()

    verify = upgrade_hooks.runpytest("-v", "-m", "verify")
    verify.assert_outcomes(passed=1)
    assert "test_verify[a] PASSED" in verify.stdout.str()


def test_all_skipped_seed_writes_selection(upgrade_session, manifest):
    upgrade_session.runpytest("-m", "seed").assert_outcomes(skipped=1, deselected=1)

    document = json.loads(manifest.read_text())
    assert document["selected"] == ["upg-skipped"]
    assert document["scenarios"] == {}


@pytest.mark.parametrize("args", [("-m", "seed", "--collect-only"), ("-m", "verify")])
def test_non_seed_runs_do_not_write_manifest(upgrade_session, manifest, args):
    result = upgrade_session.runpytest(*args)

    assert result.ret == pytest.ExitCode.OK
    assert not manifest.exists()


def test_rejected_mixed_run_preserves_manifest(upgrade_session, manifest):
    original = json.dumps({"schema": upgrade.SCHEMA, "scenarios": {"upg-old": {"k": "v"}}})
    manifest.write_text(original)

    result = upgrade_session.runpytest("--cache-clear")

    assert result.ret == pytest.ExitCode.USAGE_ERROR
    assert manifest.read_text() == original


def test_seed_document_records_selected_scenarios(manifest):
    manifest.write_text(json.dumps({
        "schema": upgrade.SCHEMA,
        "scenarios": {"upg-old": {"k": "v"}},
        "selected": ["upg-old", "upg-skipped"],
    }))
    config, _ = make_config()

    document = upgrade._open_seed_document(
        config, [FakeItem("upg-b"), FakeItem("upg-a"), FakeItem()]
    )

    assert document["selected"] == ["upg-a", "upg-b", "upg-old", "upg-skipped"]
    assert document["scenarios"] == {"upg-old": {"k": "v"}}


def test_verify_deselects_scenarios_not_selected_at_seed(manifest):
    manifest.write_text(json.dumps({
        "schema": upgrade.SCHEMA, "scenarios": {}, "selected": ["upg-a"],
    }))
    config, deselected = make_config()
    seeded, other, unnamed = FakeItem("upg-a"), FakeItem("upg-b"), FakeItem()
    items = [seeded, other, unnamed]

    upgrade._deselect_unseeded(config, items)

    assert items == [seeded, unnamed]
    assert deselected == [other]


@pytest.mark.parametrize("document", [
    None,
    {"schema": upgrade.SCHEMA, "scenarios": {}},
    {"schema": upgrade.SCHEMA + 1, "scenarios": {}, "selected": ["upg-a"]},
])
def test_verify_keeps_all_scenarios_without_usable_selection(manifest, document):
    if document is not None:
        manifest.write_text(json.dumps(document))
    config, deselected = make_config()
    items = [FakeItem("upg-a"), FakeItem("upg-b")]

    upgrade._deselect_unseeded(config, items)

    assert len(items) == 2
    assert not deselected
