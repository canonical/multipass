/*
 * Copyright (C) Canonical, Ltd.
 *
 * This program is free software; you can redistribute it and/or modify
 * it under the terms of the GNU General Public License version 3 as
 * published by the Free Software Foundation.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <http://www.gnu.org/licenses/>.
 *
 */

#pragma once

#include "shared/windows/dhcp_release.h"
#include "tests/unit/common.h"
#include "tests/unit/mock_singleton_helpers.h"

namespace multipass::test
{
class MockDhcpRelease : public DhcpRelease
{
public:
    using DhcpRelease::DhcpRelease;

    MOCK_METHOD(bool,
                send_release,
                (const std::string& mac_address,
                 const IPAddress& client_ip,
                 const IPAddress& server_ip),
                (const, override));

    MP_MOCK_SINGLETON_BOILERPLATE(MockDhcpRelease, DhcpRelease);
};
} // namespace multipass::test
