#!/usr/bin/env python3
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

"""Conftest for the version upgrade suite.

The suite lives at ``tests/upgrade`` (a sibling of ``tests/cli``) and is its own
entry point, selected by marker:

    pytest tests/upgrade -m seed       # provision VMs on the installed version
    pytest tests/upgrade -m verify     # validate them after the package upgrade

It reuses the entire cli framework via ``pytest_plugins`` (the daemon
controllers, the ``multipassd`` governor fixture, the sudo/binary session setup,
and the shared ``--driver`` / ``--daemon-controller`` / ``--vm-*`` options). The
``cli`` package is importable because pytest puts ``tests/`` on ``sys.path``
(both ``tests/cli`` and ``tests/upgrade`` are packages; ``tests`` is not).

The manifest -- a plain JSON document -- is the only thing shared between the
two runs. The seed tests fill in ``seed_manifest`` (persisted at session end);
the verify tests read ``verify_manifest``.

Note: because ``pytest_plugins`` must sit in a top-level conftest, run this
suite via its own path (``pytest tests/upgrade``), not as part of a combined
``pytest tests`` invocation.
"""

import json
import logging
from dataclasses import dataclass
from pathlib import Path
from types import SimpleNamespace

import pytest

from cli.config import cfg
from cli.multipass import get_multipass_version, vm_exists, multipass
from .helpers import enable_privileged_mounts

# Reuse the whole cli test framework (options, fixtures, governor, session setup).
pytest_plugins = ["cli.conftest"]

SCHEMA = 1

#: pytest cache key marking that a previous seed run wrote the manifest, so the
#: next one merges into it. ``pytest --cache-clear`` drops it to start fresh.
KEEP_MANIFEST_CACHE_KEY = "upgrade_tests/keep_manifest"

# Establish the namespace at import time so it is always safe to read.
cfg.upgrade = SimpleNamespace(manifest="upgrade-manifest.json")


def pytest_addoption(parser):
    parser.addoption(
        "--upgrade-manifest",
        default="upgrade-manifest.json",
        help="Path to the JSON manifest carrying upgrade expectations between "
        "the seed (`-m seed`) and verify (`-m verify`) runs.",
    )


def pytest_configure(config):
    cfg.upgrade.manifest = config.getoption("--upgrade-manifest")


#: The seed run's manifest document: opened once seed tests are collected and
#: written at session end.
SEED_DOCUMENT = pytest.StashKey[dict]()


def _item_scenario(item):
    marker = item.get_closest_marker("scenario")
    return marker.args[0] if marker is not None and marker.args else None


def _open_seed_document(config, items) -> dict:
    """Start the seed run's manifest, recording which scenarios it selected.

    ``selected`` lists every scenario the seed run collected, including those it
    then skips, so the verify run checks exactly the same scenarios. That keeps
    the two phases paired when the seed run is filtered or sharded (e.g. by
    pytest-split).

    Scenarios from a previous seed run are merged in so a partial re-seed (e.g.
    ``--lf``) updates the failed scenarios without dropping the rest. Run with
    ``--cache-clear`` to start from an empty manifest instead. Without the cache
    plugin (``-p no:cacheprovider``), an existing manifest is always merged.
    """
    meta = {"driver": cfg.driver, "controller": cfg.daemon_controller}
    document = {"schema": SCHEMA, "seed": meta, "scenarios": {}}
    selected = {_item_scenario(item) for item in items} - {None}

    cache = getattr(config, "cache", None)
    keep = cache is None or cache.get(KEEP_MANIFEST_CACHE_KEY, False)
    if cache is not None:
        cache.set(KEEP_MANIFEST_CACHE_KEY, True)

    path = Path(cfg.upgrade.manifest)
    if keep and path.exists():
        prior = json.loads(path.read_text())
        if prior.get("schema") == SCHEMA:
            scenarios = prior.get("scenarios", {})
            logging.info(
                "upgrade :: merging into existing manifest %s (%d scenario(s); "
                "run with `--cache-clear` to start fresh)", path, len(scenarios)
            )
            document["scenarios"].update(scenarios)
            selected.update(prior.get("selected", []), scenarios)

    document["selected"] = sorted(selected)
    return document


def pytest_collection_finish(session):
    config = session.config
    # Pytest still calls this hook after the phase guard rejects a mixed run.
    if config.option.collectonly or any(item.get_closest_marker("verify") for item in session.items):
        return
    if any(item.get_closest_marker("seed") for item in session.items):
        config.stash[SEED_DOCUMENT] = _open_seed_document(config, session.items)


def pytest_sessionfinish(session):
    """Write the seed manifest, even if every selected seed test was skipped."""
    document = session.config.stash.get(SEED_DOCUMENT, None)
    if document is None:
        return
    path = Path(cfg.upgrade.manifest)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(document, indent=2, sort_keys=True))
    tmp.replace(path)
    logging.info(
        "upgrade :: wrote %d record(s) to %s", len(document["scenarios"]), path
    )


@pytest.fixture(scope="session")
def seed_manifest(request):
    """Dict the seed tests fill in; written to disk once at session end.

    Only exists when seed tests run (``-m seed``), so the verify run never
    overwrites the manifest.
    """
    document = request.config.stash[SEED_DOCUMENT]
    document["seed"]["version"] = str(get_multipass_version())
    return document["scenarios"]


@pytest.fixture(scope="session")
def verify_manifest():
    """Load the manifest produced by the seed run; only used by ``-m verify``."""
    path = Path(cfg.upgrade.manifest)
    if not path.exists():
        pytest.fail(
            f"Upgrade manifest not found at `{path}`. Run the seed phase "
            "(`pytest tests/upgrade -m seed`) first."
        )
    document = json.loads(path.read_text())
    assert document.get("schema") == SCHEMA, (
        f"Unsupported upgrade manifest schema `{document.get('schema')}` "
        f"(this harness speaks `{SCHEMA}`)."
    )
    seeded = document.get("seed", {})
    if seeded.get("driver") != cfg.driver or seeded.get("controller") != cfg.daemon_controller:
        pytest.fail(
            f"Upgrade manifest was seeded with driver={seeded.get('driver')} controller={seeded.get('controller')}, "
            f"but verify is running with driver={cfg.driver} controller={cfg.daemon_controller}."
        )
    logging.info(
        "upgrade :: verifying upgrade %s -> %s (driver=%s, controller=%s)",
        seeded.get("version"), get_multipass_version(),
        cfg.driver, cfg.daemon_controller,
    )
    yield document["scenarios"]


@dataclass
class Scenario:
    """An upgrade scenario: its name (normally the seeded VM's) and its slice of
    the manifest.

    Seed tests fill ``record`` in; verify tests read it back. Tests name their VM
    once with ``@pytest.mark.scenario("<vm-name>")`` and request the matching
    fixture, instead of indexing the manifest by hand.
    """

    vm: str
    record: dict


def _scenario_vm(request) -> str:
    marker = request.node.get_closest_marker("scenario")
    if marker is None or not marker.args:
        raise pytest.UsageError(
            f"{request.node.nodeid} must name its VM with "
            "`@pytest.mark.scenario('<vm-name>')`"
        )
    return marker.args[0]


@pytest.fixture
def seed_scenario(request, seed_manifest):
    """Bind a seed test to a fresh manifest slice, keyed by its scenario VM."""
    vm = _scenario_vm(request)
    return Scenario(vm, seed_manifest.setdefault(vm, {}))


@pytest.fixture
def scenario(request):
    """Bind a test to its manifest slice, dispatching on the seed/verify marker.

    Lazily resolves only the matching phase fixture (via ``getfixturevalue``), so
    the seed run never loads the verify manifest and the verify run never
    instantiates -- and so overwrites -- the seed manifest.
    """
    if request.node.get_closest_marker("seed"):
        return request.getfixturevalue("seed_scenario")
    if request.node.get_closest_marker("verify"):
        return request.getfixturevalue("verify_scenario")
    raise pytest.UsageError(
        f"{request.node.nodeid} requests `scenario` but is marked neither "
        "`seed` nor `verify`"
    )


@pytest.fixture
def verify_scenario(request, verify_manifest):
    """Bind a verify test to its recorded slice and purge the VM afterwards.

    A scenario absent from the manifest was skipped at seed time (a feature the
    upgrade's *from* version lacked), so skip it here too rather than fail: the
    manifest is the record of what was actually seeded. Verify only runs when the
    seed phase had no failures, so absence can only mean a deliberate seed skip.

    The purge runs in teardown, so the VM is removed even if the test fails --
    the natural way to keep verify tests clean with nothing to forget per test.
    """
    vm = _scenario_vm(request)
    if vm not in verify_manifest:
        pytest.skip(f"Scenario `{vm}` was not seeded (absent from manifest); nothing to verify.")
    yield Scenario(vm, verify_manifest[vm])
    if vm_exists(vm):
        assert multipass("delete", vm, "--purge"), f"Failed to purge `{vm}` after verify"


@pytest.fixture(scope="session", autouse=True)
def _daemon_running(environment_setup, multipassd_session_scoped):
    """Keep the daemon up for the whole suite via the cli session governor.

    ``environment_setup`` first: both are session-scoped, so the controller env
    (macOS: the launchd swap whose ``bootout`` SIGTERMs the daemon) must be
    ordered before the governor explicitly.
    """
    enable_privileged_mounts(multipassd_session_scoped)
    yield multipassd_session_scoped


@pytest.hookimpl(trylast=True)
def pytest_collection_modifyitems(config, items):
    """Guard the seed/verify split: a test belongs to one phase, and a single
    pytest invocation must not mix the two (the package upgrade happens between
    them, so they are always separate runs).

    ``trylast`` so this runs after pytest's own ``-m`` deselection: when a phase
    is selected, ``items`` holds only that phase and the guard stays quiet.
    """
    if config.option.collectonly:
        return

    phases = {"seed", "verify"}
    selected = set()
    for item in items:
        marks = phases & {mark.name for mark in item.iter_markers()}
        if len(marks) > 1:
            raise pytest.UsageError(f"{item.nodeid} is both seed and verify")
        selected |= marks

    if len(selected) > 1:
        raise pytest.UsageError(
            "seed and verify tests must be run separately; "
            "select a phase with `-m seed` or `-m verify`."
        )

    if selected == {"verify"}:
        _deselect_unseeded(config, items)


def _deselect_unseeded(config, items):
    """Verify only the scenarios the seed run selected (see ``_open_seed_document``).

    Manifests without a ``selected`` list (older harness versions) keep every
    verify test.
    """
    path = Path(cfg.upgrade.manifest)
    if not path.exists():
        return
    document = json.loads(path.read_text())
    if document.get("schema") != SCHEMA or "selected" not in document:
        return

    seeded = set(document["selected"])
    keep, drop = [], []
    for item in items:
        scenario = _item_scenario(item)
        (keep if scenario is None or scenario in seeded else drop).append(item)
    if drop:
        config.hook.pytest_deselected(items=drop)
        items[:] = keep
