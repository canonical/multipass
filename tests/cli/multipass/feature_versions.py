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

import platform
import pytest

from packaging import version as ver
from packaging.specifiers import SpecifierSet
from .helpers import get_multipass_version


def _feature_version(name):
    # Optional keys: "min"/"max" gate on Multipass version, "unsupported_arch"
    # lists host architectures lacking it.
    feats = {
        "appliances": {"min": ver.parse("1"), "max": ver.parse("1.16")},
        "blueprints": {"max": ver.parse("1.16")},
        "debian_images": {
            "min": ver.parse("1.17"),
            "unsupported_arch": {"s390x"}
        },
        "fedora_images": {"min": ver.parse("1.17")},
        "core_remote": {"min": ver.parse("1.17")},
        "core26_images": {"min": ver.parse("1.16.3")},
        "wait_ready": {"min": ver.parse("1.17")},
        "az": {"min": ver.parse("1.17")},
        "dns_resolution": {"min": ver.parse("1.18")},
    }
    assert name in feats, f"No such feature: {name}"
    return feats[name]


def multipass_version_has_feature(feature_name, version=None):
    """Check if a particular version of Multipass has the specified feature.
    Version is set to current by default."""

    if not version:
        version = get_multipass_version()

    fv = _feature_version(feature_name)

    if "min" in fv:
        if not version >= fv["min"]:
            return False

    if "max" in fv:
        if not version <= fv["max"]:
            return False

    return True


def host_arch_has_feature(feature_name, arch=None):
    """Check if the specified feature is available on a CPU architecture.
    Architecture is set to the host's by default."""

    unsupported = _feature_version(feature_name).get("unsupported_arch", set())
    return (arch or platform.machine()) not in unsupported


def requires_feature(feature_name):
    """
    Mark tests or parameters to skip before fixtures run when the Multipass
    version or host architecture lacks the given feature.

    Usage:
        @requires_feature("debian_images")
        def test_launch_debian(instance):
            ...
    """

    if not multipass_version_has_feature(feature_name):
        return pytest.mark.skip(
            reason=f"The version does not support `{feature_name}`")
    return pytest.mark.skipif(
        not host_arch_has_feature(feature_name),
        reason=f"The `{platform.machine()}` architecture does not support `{feature_name}`"
    )


def requires_multipass(spec: str):
    """
    Decorator to skip tests unless Multipass version matches the specifier.

    Usage:
        @requires_multipass(">=1.14")
        def test_snapshot_feature():
            ...

        @requires_multipass(">=1.12,<1.15")
        def test_deprecated_feature():
            ...

    Returns a marker evaluated at test setup (after the daemon starts) rather
    than calling `get_multipass_version()` at import/collection time, when the
    daemon may not have started or created its root certificate yet.
    """
    SpecifierSet(spec)
    return pytest.mark.requires_multipass(spec)
