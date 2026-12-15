/*
 * Copyright (C) Canonical, Ltd.
 *
 * This program is free software; you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation; version 3.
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

#include "common.h"
#include "mock_file_ops.h"
#include "mock_platform.h"
#include "mock_utils.h"

#include <multipass/subnet.h>

namespace mp = multipass;
namespace mpt = mp::test;
using namespace testing;

TEST(SubnetTest, canInitializeFromIpCidrPair)
{
    mp::Subnet subnet{mp::IPAddress("192.168.0.0"), 24};

    EXPECT_EQ(subnet.masked_address(), mp::IPAddress("192.168.0.0"));
    EXPECT_EQ(subnet.prefix_length(), 24);
}

TEST(SubnetTest, canInitializeFromString)
{
    mp::Subnet subnet{"192.168.0.0/24"};

    EXPECT_EQ(subnet.masked_address(), mp::IPAddress("192.168.0.0"));
    EXPECT_EQ(subnet.prefix_length(), 24);
}

TEST(Subet, throwsOnInvalidIP)
{
    EXPECT_THROW(mp::Subnet{""}, std::invalid_argument);
    EXPECT_THROW(mp::Subnet{"thisisnotanipithinkbuticouldbewrong"}, std::invalid_argument);

    EXPECT_THROW(mp::Subnet{"192.168/16"}, std::invalid_argument);
    EXPECT_THROW(mp::Subnet{"/24"}, std::invalid_argument);
    EXPECT_THROW(mp::Subnet{"/"}, std::invalid_argument);

    MP_EXPECT_THROW_THAT(mp::Subnet{"192.168.XXX.XXX/16"},
                         std::invalid_argument,
                         mpt::match_what(HasSubstr("invalid IP address 192.168.XXX.XXX")));
}

TEST(SubnetTest, throwsOnLargePrefixLength)
{
    // boundary case
    MP_EXPECT_THROW_THAT(mp::Subnet{"192.168.0.0/33"},
                         mp::Subnet::PrefixLengthOutOfRange,
                         mpt::match_what(HasSubstr("33")));
    MP_EXPECT_THROW_THAT((mp::Subnet{mp::IPAddress{"192.168.0.0"}, 33}),
                         mp::Subnet::PrefixLengthOutOfRange,
                         mpt::match_what(HasSubstr("33")));

    // at 8 bit limit
    MP_EXPECT_THROW_THAT(mp::Subnet{"192.168.0.0/255"},
                         mp::Subnet::PrefixLengthOutOfRange,
                         mpt::match_what(HasSubstr("255")));

    // above 8 bit limit
    MP_EXPECT_THROW_THAT(mp::Subnet{"192.168.0.0/81101337"},
                         mp::Subnet::PrefixLengthOutOfRange,
                         mpt::match_what(HasSubstr("81101337")));

    // extreme case
    MP_EXPECT_THROW_THAT(
        mp::Subnet{"192.168.0.0/895231337890712387952378952359871235987169601436"},
        mp::Subnet::PrefixLengthOutOfRange,
        mpt::match_what(HasSubstr("895231337890712387952378952359871235987169601436")));
}

TEST(SubnetTest, throwsOnNegativePrefixLength)
{
    MP_EXPECT_THROW_THAT(mp::Subnet{"192.168.0.0/-24"},
                         mp::Subnet::PrefixLengthOutOfRange,
                         mpt::match_what(HasSubstr("-24")));
}

TEST(SubnetTest, givesCorrectRange)
{
    mp::Subnet subnet{"192.168.0.0/24"};
    EXPECT_EQ(subnet.masked_address(), mp::IPAddress{"192.168.0.0"});
    EXPECT_EQ(subnet.min_address(), mp::IPAddress{"192.168.0.1"});
    EXPECT_EQ(subnet.max_address(), mp::IPAddress{"192.168.0.254"});
    EXPECT_EQ(subnet.usable_address_count(), 254);

    subnet = mp::Subnet{"121.212.1.152/11"};
    EXPECT_EQ(subnet.masked_address(), mp::IPAddress{"121.192.0.0"});
    EXPECT_EQ(subnet.min_address(), mp::IPAddress{"121.192.0.1"});
    EXPECT_EQ(subnet.max_address(), mp::IPAddress{"121.223.255.254"});
    EXPECT_EQ(subnet.usable_address_count(), 2097150);

    subnet = mp::Subnet{"0.0.0.0/0"};
    EXPECT_EQ(subnet.masked_address(), mp::IPAddress{"0.0.0.0"});
    EXPECT_EQ(subnet.min_address(), mp::IPAddress{"0.0.0.1"});
    EXPECT_EQ(subnet.max_address(), mp::IPAddress{"255.255.255.254"});
    EXPECT_EQ(subnet.usable_address_count(), 4294967294);

    subnet = mp::Subnet{"12.34.56.78/31"};
    EXPECT_EQ(subnet.masked_address(), mp::IPAddress{"12.34.56.78"});
    EXPECT_EQ(subnet.min_address(), mp::IPAddress{"12.34.56.78"});
    EXPECT_EQ(subnet.max_address(), mp::IPAddress{"12.34.56.79"});
    EXPECT_EQ(subnet.usable_address_count(), 2);

    subnet = mp::Subnet{"12.34.56.78/32"};
    EXPECT_EQ(subnet.masked_address(), mp::IPAddress{"12.34.56.78"});
    EXPECT_EQ(subnet.min_address(), mp::IPAddress{"12.34.56.78"});
    EXPECT_EQ(subnet.max_address(), mp::IPAddress{"12.34.56.78"});
    EXPECT_EQ(subnet.usable_address_count(), 1);
}

TEST(SubnetTest, getsAddress)
{
    mp::Subnet subnet{"192.168.255.52/24"};
    EXPECT_EQ(subnet.address(), mp::IPAddress{"192.168.255.52"});

    subnet = mp::Subnet{"255.168.1.152/8"};
    EXPECT_EQ(subnet.address(), mp::IPAddress{"255.168.1.152"});

    subnet = mp::Subnet{"192.168.1.152/0"};
    EXPECT_EQ(subnet.address(), mp::IPAddress{"192.168.1.152"});

    subnet = mp::Subnet{"255.212.1.152/13"};
    EXPECT_EQ(subnet.address(), mp::IPAddress{"255.212.1.152"});
}

TEST(SubnetTest, networkAddressConvertsToMaskedIP)
{
    mp::Subnet subnet{"192.168.255.52/24"};
    EXPECT_EQ(subnet.masked_address(), mp::IPAddress{"192.168.255.0"});

    subnet = mp::Subnet{"255.168.1.152/8"};
    EXPECT_EQ(subnet.masked_address(), mp::IPAddress{"255.0.0.0"});

    subnet = mp::Subnet{"192.168.1.152/0"};
    EXPECT_EQ(subnet.masked_address(), mp::IPAddress{"0.0.0.0"});

    subnet = mp::Subnet{"255.212.1.152/13"};
    EXPECT_EQ(subnet.masked_address(), mp::IPAddress{"255.208.0.0"});
}

TEST(SubnetTest, getsBroadcastAddress)
{
    mp::Subnet subnet{"192.168.255.52/24"};
    EXPECT_EQ(subnet.broadcast_address(), mp::IPAddress{"192.168.255.255"});

    subnet = mp::Subnet{"255.168.1.152/8"};
    EXPECT_EQ(subnet.broadcast_address(), mp::IPAddress{"255.255.255.255"});

    subnet = mp::Subnet{"192.168.1.152/0"};
    EXPECT_EQ(subnet.broadcast_address(), mp::IPAddress{"255.255.255.255"});

    subnet = mp::Subnet{"255.212.1.152/13"};
    EXPECT_EQ(subnet.broadcast_address(), mp::IPAddress{"255.215.255.255"});

    // Subnets of /31 or /32 don't have broadcast addresses.
    subnet = mp::Subnet{"192.168.1.152/31"};
    MP_EXPECT_THROW_THAT((void)subnet.broadcast_address(),
                         mp::Subnet::NoBroadcastAddressError,
                         mpt::match_what(HasSubstr("/31")));

    subnet = mp::Subnet{"192.168.1.152/32"};
    MP_EXPECT_THROW_THAT((void)subnet.broadcast_address(),
                         mp::Subnet::NoBroadcastAddressError,
                         mpt::match_what(HasSubstr("/32")));
}

TEST(SubnetTest, getSubnetMaskReturnsSubnetMask)
{
    mp::Subnet subnet{"192.168.0.1/24"};
    EXPECT_EQ(subnet.subnet_mask(), mp::IPAddress("255.255.255.0"));

    subnet = mp::Subnet{"192.168.0.1/21"};
    EXPECT_EQ(subnet.subnet_mask(), mp::IPAddress("255.255.248.0"));

    subnet = mp::Subnet{"192.168.0.1/16"};
    EXPECT_EQ(subnet.subnet_mask(), mp::IPAddress("255.255.0.0"));

    subnet = mp::Subnet{"192.168.0.1/9"};
    EXPECT_EQ(subnet.subnet_mask(), mp::IPAddress("255.128.0.0"));

    subnet = mp::Subnet{"192.168.0.1/4"};
    EXPECT_EQ(subnet.subnet_mask(), mp::IPAddress("240.0.0.0"));

    subnet = mp::Subnet{"192.168.0.1/0"};
    EXPECT_EQ(subnet.subnet_mask(), mp::IPAddress("0.0.0.0"));
}

TEST(SubnetTest, canonicalConvertsToMaskedIP)
{
    mp::Subnet subnet{"192.168.255.52/24"};
    EXPECT_EQ(subnet.canonical(), mp::Subnet{"192.168.255.0/24"});

    subnet = mp::Subnet{"255.168.1.152/8"};
    EXPECT_EQ(subnet.canonical(), mp::Subnet{"255.0.0.0/8"});

    subnet = mp::Subnet{"192.168.1.152/0"};
    EXPECT_EQ(subnet.canonical(), mp::Subnet{"0.0.0.0/0"});

    subnet = mp::Subnet{"255.212.1.152/13"};
    EXPECT_EQ(subnet.canonical(), mp::Subnet{"255.208.0.0/13"});
}

TEST(SubnetTest, canConvertToString)
{
    mp::Subnet subnet{"192.168.0.1/24"};
    EXPECT_EQ(subnet.to_cidr(), "192.168.0.1/24");

    subnet = mp::Subnet{"255.0.255.0/8"};
    EXPECT_EQ(subnet.to_cidr(), "255.0.255.0/8");

    subnet = mp::Subnet{"255.0.255.0/0"};
    EXPECT_EQ(subnet.to_cidr(), "255.0.255.0/0");
}

TEST(SubnetTest, sizeGetsTheRightSize)
{
    mp::Subnet subnet{"192.168.0.1/24"};
    EXPECT_EQ(subnet.size(24), 1);
    EXPECT_EQ(subnet.size(25), 2);
    EXPECT_EQ(subnet.size(30), 64);

    subnet = mp::Subnet{"255.0.255.0/8"};
    EXPECT_EQ(subnet.size(9), 2);
}

TEST(SubnetTest, sizeHandlesSmallerPrefixLength)
{
    mp::Subnet subnet{"192.168.0.1/24"};
    EXPECT_EQ(subnet.size(23), 0);
    EXPECT_EQ(subnet.size(16), 0);
    EXPECT_EQ(subnet.size(0), 0);

    subnet = mp::Subnet{"255.0.255.0/8"};
    EXPECT_EQ(subnet.size(7), 0);
}

TEST(SubnetTest, containsWorksOnContainedSubnets)
{
    mp::Subnet container{"192.168.0.0/16"};

    // self
    EXPECT_TRUE(container.contains(container));

    // bounds
    mp::Subnet subnet{"192.168.0.0/17"};
    EXPECT_TRUE(container.contains(subnet));

    subnet = mp::Subnet{"192.168.128.0/17"};
    EXPECT_TRUE(container.contains(subnet));

    // sanity cases
    subnet = mp::Subnet{"192.168.72.0/24"};
    EXPECT_TRUE(container.contains(subnet));

    subnet = mp::Subnet{"192.168.123.220/30"};
    EXPECT_TRUE(container.contains(subnet));
}

TEST(SubnetTest, containsWorksOnUnContainedSubnets)
{
    mp::Subnet subnet{"172.17.0.0/16"};

    // boundary (subset)
    mp::Subnet container{"172.17.0.0/15"};
    EXPECT_FALSE(subnet.contains(container));

    // boundaries (disjoint)
    container = mp::Subnet{"172.16.0.0/16"};
    EXPECT_FALSE(subnet.contains(container));

    container = mp::Subnet{"172.18.0.0/16"};
    EXPECT_FALSE(subnet.contains(container));

    // disjoint
    container = mp::Subnet{"192.168.1.0/24"};
    EXPECT_FALSE(subnet.contains(container));

    container = mp::Subnet{"172.1.0.0/16"};
    EXPECT_FALSE(subnet.contains(container));

    // subset
    container = mp::Subnet{"0.0.0.0/0"};
    EXPECT_FALSE(subnet.contains(container));

    container = mp::Subnet{"172.0.0.0/8"};
    EXPECT_FALSE(subnet.contains(container));
}

TEST(SubnetTest, containsWorksOnContainedIps)
{
    mp::Subnet subnet{"10.0.0.0/8"};

    // boundaries
    mp::IPAddress ip{"10.0.0.0"};
    EXPECT_TRUE(subnet.contains(ip));

    ip = mp::IPAddress{"10.255.255.255"};
    EXPECT_TRUE(subnet.contains(ip));

    // sanity
    ip = mp::IPAddress{"10.1.2.3"};
    EXPECT_TRUE(subnet.contains(ip));

    ip = mp::IPAddress{"10.168.172.192"};
    EXPECT_TRUE(subnet.contains(ip));
}

TEST(SubnetTest, containsWorksOnUnContainedIps)
{
    mp::Subnet subnet{"192.168.66.0/24"};

    // boundaries
    mp::IPAddress ip{"192.168.67.0"};
    EXPECT_FALSE(subnet.contains(ip));

    ip = mp::IPAddress{"192.168.65.255"};
    EXPECT_FALSE(subnet.contains(ip));

    // sanity
    ip = mp::IPAddress{"0.0.0.0"};
    EXPECT_FALSE(subnet.contains(ip));

    ip = mp::IPAddress{"255.255.255.255"};
    EXPECT_FALSE(subnet.contains(ip));

    ip = mp::IPAddress{"192.168.1.72"};
    EXPECT_FALSE(subnet.contains(ip));
}

TEST(SubnetTest, relationalComparisonsWorkAsExpected)
{
    const mp::Subnet low{"0.0.0.0/0"};
    const mp::Subnet middle{"192.168.0.0/16"};
    const mp::Subnet submiddle{middle.masked_address(), 24};
    const mp::Subnet high{"255.255.255.0/24"};

    EXPECT_LT(low, middle);
    EXPECT_LT(low, submiddle);
    EXPECT_LT(low, high);
    EXPECT_LE(low, low);
    EXPECT_GE(low, low);

    EXPECT_GT(high, low);
    EXPECT_GT(high, submiddle);
    EXPECT_GT(high, middle);

    EXPECT_GT(middle, low);
    EXPECT_GT(middle, submiddle);
    EXPECT_LT(middle, high);

    EXPECT_GT(submiddle, low);
    EXPECT_LT(submiddle, middle);
    EXPECT_LT(submiddle, high);
}

struct SubnetAllocatorTest : public Test
{
    const mp::Subnet subnet{"192.168.0.1/16"};

    mpt::MockPlatform::GuardedMock mock_platform_injection{mpt::MockPlatform::inject<StrictMock>()};
    mpt::MockPlatform& mock_platform = *mock_platform_injection.first;
};

TEST_F(SubnetAllocatorTest, nextAvailableWorks)
{
    EXPECT_CALL(mock_platform, subnet_used_locally).WillRepeatedly(Return(false));

    mp::SubnetAllocator allocator{subnet, 24};
    auto res1 = allocator.next_available();
    EXPECT_EQ(res1.prefix_length(), 24);
    EXPECT_EQ(res1.masked_address(), mp::IPAddress{"192.168.0.0"});

    auto res2 = allocator.next_available();
    EXPECT_EQ(res2.prefix_length(), 24);
    EXPECT_EQ(res2.masked_address(), mp::IPAddress{"192.168.1.0"});

    auto res3 = allocator.next_available();
    EXPECT_EQ(res3.prefix_length(), 24);
    EXPECT_EQ(res3.masked_address(), mp::IPAddress{"192.168.2.0"});
}

TEST_F(SubnetAllocatorTest, nextAvailableMasksProperly)
{
    EXPECT_CALL(mock_platform, subnet_used_locally).WillRepeatedly(Return(false));

    mp::SubnetAllocator allocator{{"192.168.254.1/16"}, 24};
    auto res1 = allocator.next_available();
    EXPECT_EQ(res1.prefix_length(), 24);
    EXPECT_EQ(res1.address(), mp::IPAddress{"192.168.254.0"});
    EXPECT_EQ(res1.masked_address(), mp::IPAddress{"192.168.254.0"});

    auto res2 = allocator.next_available();
    EXPECT_EQ(res2.prefix_length(), 24);
    EXPECT_EQ(res2.address(), mp::IPAddress{"192.168.255.0"});
    EXPECT_EQ(res2.masked_address(), mp::IPAddress{"192.168.255.0"});

    auto res3 = allocator.next_available();
    EXPECT_EQ(res3.prefix_length(), 24);
    EXPECT_EQ(res3.address(), mp::IPAddress{"192.168.0.0"});
    EXPECT_EQ(res3.masked_address(), mp::IPAddress{"192.168.0.0"});
}

TEST_F(SubnetAllocatorTest, nextAvailableSkipsUsedSubnets)
{
    EXPECT_CALL(mock_platform, subnet_used_locally)
        .WillOnce(Return(true))
        .WillOnce(Return(true))
        .WillOnce(Return(false))
        .WillOnce(Return(true))
        .WillOnce(Return(false));

    mp::SubnetAllocator allocator{subnet, 24};
    auto res1 = allocator.next_available();
    EXPECT_EQ(res1.prefix_length(), 24);
    EXPECT_EQ(res1.masked_address(), mp::IPAddress{"192.168.2.0"});

    auto res2 = allocator.next_available();
    EXPECT_EQ(res2.prefix_length(), 24);
    EXPECT_EQ(res2.masked_address(), mp::IPAddress{"192.168.4.0"});
}

TEST_F(SubnetAllocatorTest, nextAvailableFailsOnBadIndex)
{
    EXPECT_CALL(mock_platform, subnet_used_locally).WillRepeatedly(Return(false));

    mp::SubnetAllocator allocator16{subnet, 16};
    std::ignore = allocator16.next_available();
    EXPECT_THROW(std::ignore = allocator16.next_available(), std::invalid_argument);

    mp::SubnetAllocator allocator17{subnet, 17};
    std::ignore = allocator17.next_available();
    std::ignore = allocator17.next_available();
    EXPECT_THROW(std::ignore = allocator17.next_available(), std::invalid_argument);
}

TEST_F(SubnetAllocatorTest, failsOnBadLength)
{
    EXPECT_THROW(std::ignore = mp::SubnetAllocator(subnet, 15), std::logic_error);
    EXPECT_THROW(std::ignore = mp::SubnetAllocator(subnet, 0), std::logic_error);
}
