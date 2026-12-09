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

#include "tests/unit/common.h"

#include "shared/windows/dhcp_release.h"

#include <span>

namespace mp = multipass;
using namespace testing;

namespace
{
TEST(DhcpRelease, buildReleasePacketEncodesRfc2131Fields)
{
    const mp::IPAddress client_ip{"10.97.5.183"};
    const mp::IPAddress server_ip{"10.97.5.1"};

    const auto packet = mp::DhcpRelease::build_release_packet("52:54:00:ef:01:02",
                                                              client_ip,
                                                              server_ip);
    ASSERT_TRUE(packet.has_value());
    ASSERT_EQ(packet->size(), 250u);

    const std::span bytes{*packet};
    EXPECT_THAT(bytes.first(4), ElementsAre(1, 1, 6, 0));
    EXPECT_THAT(bytes.subspan(12, 4), ElementsAreArray(client_ip.octets));
    EXPECT_THAT(bytes.subspan(28, 6), ElementsAre(0x52, 0x54, 0, 0xef, 1, 2));
    EXPECT_THAT(bytes.subspan(236, 4), ElementsAre(0x63, 0x82, 0x53, 0x63));
    EXPECT_THAT(bytes.subspan(240), ElementsAre(53u, 1u, 7u, 54u, 4u, 10u, 97u, 5u, 1u, 255u));
}

TEST(DhcpRelease, buildReleasePacketAcceptsDashSeparatedMac)
{
    const auto packet = mp::DhcpRelease::build_release_packet("AA-BB-CC-DD-EE-FF",
                                                              mp::IPAddress{"10.97.0.42"},
                                                              mp::IPAddress{"10.97.0.1"});
    ASSERT_TRUE(packet.has_value());
    ASSERT_GE(packet->size(), 34u);
    EXPECT_THAT(std::span{*packet}.subspan(28, 6),
                ElementsAre(0xaau, 0xbbu, 0xccu, 0xddu, 0xeeu, 0xffu));
}

TEST(DhcpRelease, buildReleasePacketRejectsInvalidMac)
{
    EXPECT_EQ(mp::DhcpRelease::build_release_packet("not-a-mac",
                                                    mp::IPAddress{"10.97.0.42"},
                                                    mp::IPAddress{"10.97.0.1"}),
              std::nullopt);
}
} // namespace
