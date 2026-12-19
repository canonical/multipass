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
#include "mock_libssh.h"

#include <multipass/ssh/plain_sftp_message.h>

#include <string_view>

namespace mp = multipass;
namespace mpt = multipass::test;
using namespace testing;

namespace
{
struct TestPlainSftpMessage : public Test
{
    using HandleReplyResult = mp::SftpMessage::HandleReplyResult;

    constexpr static auto bad_addr = 0xdeadbeefdeadbeefull; // should reliably segfault on 32/64-bit

    sftp_client_message_struct raw_msg{};
    sftp_session fake_sftp = reinterpret_cast<sftp_session>(bad_addr);
    ssh_string fake_data = reinterpret_cast<ssh_string>(bad_addr);       // same type as below
    ssh_string fake_handle = reinterpret_cast<ssh_string>(bad_addr + 1); // + 1 makes it distinct

    mpt::MockLibssh::GuardedMock guarded_mock = mpt::MockLibssh::inject<NiceMock>();
    mpt::MockLibssh& mock_libssh = *guarded_mock.first;

    std::unique_ptr<mp::PlainSftpMessage> make_message()
    {
        // PlainSftpMessage takes ownership of raw_msg, but the freeing call is mocked and no-op by
        // default. Custom expectations on sftp_client_message_free mustn't free either.
        return std::make_unique<mp::PlainSftpMessage>(raw_msg);
    }
};
} // namespace

// Wire values are checked at compile time (see sftp_wire_compat.cpp)

TEST_F(TestPlainSftpMessage, destructorFreesRawMessage)
{
    EXPECT_CALL(mock_libssh, sftp_client_message_free(&raw_msg)).Times(1);

    [[maybe_unused]] const auto msg = make_message();
}

TEST_F(TestPlainSftpMessage, typeForwardsToLibssh)
{
    const auto msg = make_message();
    EXPECT_CALL(mock_libssh, sftp_client_message_get_type(&raw_msg))
        .WillOnce(Return(static_cast<uint8_t>(SSH_FXP_WRITE)));

    EXPECT_THAT(msg->type(), Eq(mp::SftpMessageType::write));
}

TEST_F(TestPlainSftpMessage, filenameNulloptWhenAbsent)
{
    const auto msg = make_message();
    EXPECT_CALL(mock_libssh, sftp_client_message_get_filename(&raw_msg)).WillOnce(Return(nullptr));

    EXPECT_THAT(msg->filename(), Eq(std::nullopt));
}

TEST_F(TestPlainSftpMessage, filenameForwardsToLibssh)
{
    const auto msg = make_message();
    const auto filename = "/some/path";

    EXPECT_CALL(mock_libssh, sftp_client_message_get_filename(&raw_msg)).WillOnce(Return(filename));

    const auto result = msg->filename();
    EXPECT_THAT(result, Optional(std::string_view{filename}));
    EXPECT_THAT(result->data(), Eq(filename)); // same address, no local var leak
}

TEST_F(TestPlainSftpMessage, filenameEmptyWhenPresentButEmpty)
{
    const auto msg = make_message();
    EXPECT_CALL(mock_libssh, sftp_client_message_get_filename(&raw_msg)).WillOnce(Return(""));

    EXPECT_THAT(msg->filename(), Optional(IsEmpty()));
}

TEST_F(TestPlainSftpMessage, dataNulloptWhenAbsent)
{
    raw_msg.data = nullptr;
    const auto msg = make_message();

    EXPECT_THAT(msg->data(), Eq(std::nullopt));
}

TEST_F(TestPlainSftpMessage, dataReadsBinarySafeContent)
{
    raw_msg.data = fake_data;
    const auto msg = make_message();

    // embed a NUL to prove this is length-bound, not C-string-bound
    static constexpr char raw[] = {'a', '\0', 'b'};
    EXPECT_CALL(mock_libssh, ssh_string_get_char(fake_data)).WillOnce(Return(raw));
    EXPECT_CALL(mock_libssh, ssh_string_len(fake_data)).WillOnce(Return(sizeof(raw)));

    EXPECT_THAT(msg->data(), Optional(std::string_view{raw, sizeof(raw)}));
}

TEST_F(TestPlainSftpMessage, dataEmptyWhenPresentButEmpty)
{
    raw_msg.data = fake_data;
    const auto msg = make_message();

    EXPECT_CALL(mock_libssh, ssh_string_get_char(fake_data)).WillOnce(Return(""));
    EXPECT_CALL(mock_libssh, ssh_string_len(fake_data)).WillOnce(Return(0));

    EXPECT_THAT(msg->data(), Optional(IsEmpty()));
}

TEST_F(TestPlainSftpMessage, submessageNulloptWhenAbsent)
{
    const auto msg = make_message();
    EXPECT_CALL(mock_libssh, sftp_client_message_get_submessage(&raw_msg))
        .WillOnce(Return(nullptr));

    EXPECT_THAT(msg->submessage(), Eq(std::nullopt));
}

TEST_F(TestPlainSftpMessage, submessageForwardsToLibssh)
{
    const auto msg = make_message();
    const auto extension = "posix-rename@openssh.com";

    EXPECT_CALL(mock_libssh, sftp_client_message_get_submessage(&raw_msg))
        .WillOnce(Return(extension));

    const auto result = msg->submessage();
    EXPECT_THAT(result, Optional(std::string_view{extension}));
    EXPECT_THAT(result->data(), Eq(extension)); // same address, no local var leak
}

TEST_F(TestPlainSftpMessage, submessageEmptyWhenPresentButEmpty)
{
    const auto msg = make_message();
    EXPECT_CALL(mock_libssh, sftp_client_message_get_submessage(&raw_msg)).WillOnce(Return(""));

    EXPECT_THAT(msg->submessage(), Optional(IsEmpty()));
}

TEST_F(TestPlainSftpMessage, openFlagsForwardsToLibssh)
{
    const auto msg = make_message();
    constexpr uint32_t raw_flags = mp::SftpOpenFlags::write | mp::SftpOpenFlags::creat;

    EXPECT_CALL(mock_libssh, sftp_client_message_get_flags(&raw_msg)).WillOnce(Return(raw_flags));

    EXPECT_THAT(msg->open_flags(), Eq(raw_flags));
}

TEST_F(TestPlainSftpMessage, offsetReadsRawField)
{
    constexpr auto offset = 123456789ull;
    raw_msg.offset = offset;
    const auto msg = make_message();

    EXPECT_THAT(msg->offset(), Eq(offset));
}

TEST_F(TestPlainSftpMessage, lengthReadsRawField)
{
    constexpr auto length = 4096u;
    raw_msg.len = length;
    const auto msg = make_message();

    EXPECT_THAT(msg->length(), Eq(length));
}

TEST_F(TestPlainSftpMessage, attributesNulloptWhenAbsent)
{
    raw_msg.attr = nullptr;
    const auto msg = make_message();

    EXPECT_THAT(msg->attributes(), Eq(std::nullopt));
}

TEST_F(TestPlainSftpMessage, attributesMapsSelectFields)
{
    sftp_attributes_struct raw_attr{};
    raw_attr.flags = mp::SftpAttrFlags::size | mp::SftpAttrFlags::uidgid;
    raw_attr.size = 42;
    raw_attr.uid = 1000;
    raw_attr.gid = 1000;
    raw_attr.permissions = 0644;
    raw_attr.atime = 111;
    raw_attr.mtime = 222;
    raw_msg.attr = &raw_attr;

    const auto msg = make_message();
    const auto attributes = msg->attributes();

    ASSERT_TRUE(attributes.has_value());
    EXPECT_THAT(attributes->flags, Eq(raw_attr.flags));
    EXPECT_THAT(attributes->size, Eq(raw_attr.size));
    EXPECT_THAT(attributes->uid, Eq(raw_attr.uid));
    EXPECT_THAT(attributes->gid, Eq(raw_attr.gid));
    EXPECT_THAT(attributes->permissions, Eq(raw_attr.permissions));
    EXPECT_THAT(attributes->atime, Eq(raw_attr.atime));
    EXPECT_THAT(attributes->mtime, Eq(raw_attr.mtime));
}

TEST_F(TestPlainSftpMessage, handleForwardsToLibssh)
{
    raw_msg.sftp = fake_sftp;
    raw_msg.handle = fake_handle;
    const auto msg = make_message();

    int registered_id = 7;
    EXPECT_CALL(mock_libssh, sftp_handle(fake_sftp, fake_handle)).WillOnce(Return(&registered_id));

    EXPECT_THAT(msg->handle(), Eq(static_cast<void*>(&registered_id)));
}

TEST_F(TestPlainSftpMessage, removeHandleRemovesResolvedHandle)
{
    raw_msg.sftp = fake_sftp;
    raw_msg.handle = fake_handle;
    const auto msg = make_message();

    int registered_id = 7;
    ON_CALL(mock_libssh, sftp_handle(fake_sftp, fake_handle)).WillByDefault(Return(&registered_id));
    EXPECT_CALL(mock_libssh, sftp_handle_remove(fake_sftp, &registered_id)).Times(1);

    msg->remove_handle();
}

TEST_F(TestPlainSftpMessage, removeHandleNoopWhenUnresolved)
{
    raw_msg.sftp = fake_sftp;
    raw_msg.handle = fake_handle;
    const auto msg = make_message();

    ON_CALL(mock_libssh, sftp_handle(fake_sftp, fake_handle)).WillByDefault(Return(nullptr));
    EXPECT_CALL(mock_libssh, sftp_handle_remove).Times(0);

    msg->remove_handle();
}

TEST_F(TestPlainSftpMessage, replyStatusForwardsToLibssh)
{
    const auto msg = make_message();

    constexpr auto status = mp::SftpStatus::no_such_file;
    const auto why = "because";
    EXPECT_CALL(mock_libssh, sftp_reply_status(&raw_msg, static_cast<uint32_t>(status), StrEq(why)))
        .WillOnce(Return(SSH_OK));

    EXPECT_TRUE(msg->reply_status(status, why));
}

TEST_F(TestPlainSftpMessage, replyStatusFailsOnLibsshError)
{
    const auto msg = make_message();
    EXPECT_CALL(mock_libssh, sftp_reply_status(&raw_msg, _, _)).WillOnce(Return(SSH_ERROR));

    EXPECT_FALSE(msg->reply_status(mp::SftpStatus::ok, "anything"));
}

TEST_F(TestPlainSftpMessage, replyStatusWithoutMessageUsesEmptyString)
{
    const auto msg = make_message();
    EXPECT_CALL(mock_libssh, sftp_reply_status(&raw_msg, _, StrEq(""))).WillOnce(Return(SSH_OK));

    // exercises SftpMessage's own convenience overload, forwarding into the one above
    EXPECT_TRUE(msg->reply_status(mp::SftpStatus::ok));
}

TEST_F(TestPlainSftpMessage, replyAttributesForwardsConvertedFields)
{
    const auto msg = make_message();
    constexpr mp::SftpAttributes attributes{.flags = mp::SftpAttrFlags::permissions,
                                            .size = 10,
                                            .uid = 1,
                                            .gid = 2,
                                            .permissions = 0755,
                                            .atime = 3,
                                            .mtime = 4};

    const auto attr_matcher = Pointee(
        AllOf(Field(&sftp_attributes_struct::flags, attributes.flags),
              Field(&sftp_attributes_struct::size, attributes.size),
              Field(&sftp_attributes_struct::uid, attributes.uid),
              Field(&sftp_attributes_struct::gid, attributes.gid),
              Field(&sftp_attributes_struct::permissions, attributes.permissions),
              Field(&sftp_attributes_struct::atime, attributes.atime),
              Field(&sftp_attributes_struct::mtime, attributes.mtime)));

    EXPECT_CALL(mock_libssh, sftp_reply_attr(&raw_msg, attr_matcher)).WillOnce(Return(SSH_OK));

    EXPECT_TRUE(msg->reply_attributes(attributes));
}

TEST_F(TestPlainSftpMessage, replyAttributesFailsOnLibsshError)
{
    const auto msg = make_message();

    EXPECT_CALL(mock_libssh, sftp_reply_attr).WillOnce(Return(SSH_ERROR));

    EXPECT_FALSE(msg->reply_attributes(mp::SftpAttributes{}));
}

TEST_F(TestPlainSftpMessage, replyDataForwardsPointerAndLength)
{
    const auto msg = make_message();
    const std::string payload = "hello";

    EXPECT_CALL(mock_libssh,
                sftp_reply_data(&raw_msg, payload.data(), static_cast<int>(payload.size())))
        .WillOnce(Return(SSH_OK));

    EXPECT_TRUE(msg->reply_data(payload.data(), payload.size()));
}

TEST_F(TestPlainSftpMessage, replyDataFailsOnLibsshError)
{
    const auto msg = make_message();
    const std::string payload = "hello";

    EXPECT_CALL(mock_libssh, sftp_reply_data).WillOnce(Return(SSH_ERROR));

    EXPECT_FALSE(msg->reply_data(payload.data(), payload.size()));
}

TEST_F(TestPlainSftpMessage, replyNameForwardsToLibssh)
{
    const auto msg = make_message();
    constexpr auto* name = "target";
    EXPECT_CALL(mock_libssh, sftp_reply_name(&raw_msg, StrEq(name), IsNull()))
        .WillOnce(Return(SSH_OK));

    EXPECT_TRUE(msg->reply_name(name));
}

TEST_F(TestPlainSftpMessage, replyNameFailsOnLibsshError)
{
    const auto msg = make_message();
    EXPECT_CALL(mock_libssh, sftp_reply_name).WillOnce(Return(SSH_ERROR));

    EXPECT_FALSE(msg->reply_name("target"));
}

TEST_F(TestPlainSftpMessage, replyNamesAddForwardsConvertedFields)
{
    const auto msg = make_message();
    constexpr mp::SftpAttributes attributes{.flags = mp::SftpAttrFlags::size, .size = 99};
    constexpr auto* file = "file.txt";
    constexpr auto* longname = "-rw-r--r-- ...";

    const auto attr_matcher = Pointee(Field(&sftp_attributes_struct::size, attributes.size));
    EXPECT_CALL(mock_libssh,
                sftp_reply_names_add(&raw_msg, StrEq(file), StrEq(longname), attr_matcher))
        .WillOnce(Return(SSH_OK));

    EXPECT_TRUE(msg->reply_names_add(file, longname, attributes));
}

TEST_F(TestPlainSftpMessage, replyNamesAddFailsOnLibsshError)
{
    const auto msg = make_message();

    EXPECT_CALL(mock_libssh, sftp_reply_names_add).WillOnce(Return(SSH_ERROR));

    EXPECT_FALSE(msg->reply_names_add("file.txt", "-rw-r--r-- ...", mp::SftpAttributes{}));
}

TEST_F(TestPlainSftpMessage, replyNamesForwardsToLibssh)
{
    const auto msg = make_message();
    EXPECT_CALL(mock_libssh, sftp_reply_names(&raw_msg)).WillOnce(Return(SSH_OK));

    EXPECT_TRUE(msg->reply_names());
}

TEST_F(TestPlainSftpMessage, replyNamesFailsOnLibsshError)
{
    const auto msg = make_message();
    EXPECT_CALL(mock_libssh, sftp_reply_names(&raw_msg)).WillOnce(Return(SSH_ERROR));

    EXPECT_FALSE(msg->reply_names());
}

TEST_F(TestPlainSftpMessage, replyHandleFailsWhenAllocFails)
{
    raw_msg.sftp = fake_sftp;
    const auto msg = make_message();

    int id = 42;
    EXPECT_CALL(mock_libssh, sftp_handle_alloc(fake_sftp, &id)).WillOnce(Return(nullptr));
    EXPECT_CALL(mock_libssh, sftp_reply_handle).Times(0);
    EXPECT_CALL(mock_libssh, ssh_string_free).Times(0);
    EXPECT_CALL(mock_libssh, sftp_handle_remove).Times(0);

    EXPECT_EQ(msg->reply_handle(&id), HandleReplyResult::registration_failed);
}

TEST_F(TestPlainSftpMessage, replyHandleSucceeds)
{
    raw_msg.sftp = fake_sftp;
    const auto msg = make_message();

    int id = 31;
    EXPECT_CALL(mock_libssh, sftp_handle_alloc(fake_sftp, &id)).WillOnce(Return(fake_handle));
    EXPECT_CALL(mock_libssh, sftp_reply_handle(&raw_msg, fake_handle)).WillOnce(Return(SSH_OK));
    EXPECT_CALL(mock_libssh, ssh_string_free(fake_handle)).Times(1);
    EXPECT_CALL(mock_libssh, sftp_handle_remove).Times(0);

    EXPECT_EQ(msg->reply_handle(&id), HandleReplyResult::sent);
}

TEST_F(TestPlainSftpMessage, replyHandleFailsWhenSendFails)
{
    raw_msg.sftp = fake_sftp;
    const auto msg = make_message();

    int id = 42;
    EXPECT_CALL(mock_libssh, sftp_handle_alloc(fake_sftp, &id)).WillOnce(Return(fake_handle));
    EXPECT_CALL(mock_libssh, sftp_reply_handle(&raw_msg, fake_handle)).WillOnce(Return(SSH_ERROR));
    EXPECT_CALL(mock_libssh, ssh_string_free(fake_handle))
        .Times(1); // still freed, whatever happens
    EXPECT_CALL(mock_libssh, sftp_handle_remove(fake_sftp, &id)).Times(1);

    EXPECT_EQ(msg->reply_handle(&id), HandleReplyResult::send_failed);
}
