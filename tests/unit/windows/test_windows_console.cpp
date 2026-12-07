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

#include <tests/unit/common.h>
#include <tests/unit/mock_libssh.h>

#include <src/platform/console/windows_console.h>
#include <src/platform/console/windows_terminal.h>

#include <cstring>
#include <memory>
#include <string>

namespace mp = multipass;
namespace mpt = multipass::test;

using namespace testing;

namespace
{
constexpr auto chunk = 4096u;
constexpr DWORD pipe_size = 65536;

auto read_returning(std::string data)
{
    return [data = std::move(data)](ssh_channel, void* dest, uint32_t count, int) {
        EXPECT_LE(data.size(), count);
        std::memcpy(dest, data.data(), data.size());
        return static_cast<int>(data.size());
    };
}

std::string read_available(HANDLE pipe)
{
    DWORD available{0};
    if (!PeekNamedPipe(pipe, nullptr, 0, nullptr, &available, nullptr) || available == 0)
        return {};

    std::string data(available, '\0');
    DWORD num_read{0};
    if (!ReadFile(pipe, data.data(), available, &num_read, nullptr))
        return {};

    data.resize(num_read);
    return data;
}

struct TestWindowsConsole : public Test
{
    TestWindowsConsole()
    {
        EXPECT_TRUE(CreatePipe(&out_read, &out_write, nullptr, pipe_size));
        EXPECT_TRUE(CreatePipe(&err_read, &err_write, nullptr, pipe_size));

        // The console picks up the standard handles when it is created, so it writes to the pipes
        SetStdHandle(STD_OUTPUT_HANDLE, out_write);
        SetStdHandle(STD_ERROR_HANDLE, err_write);

        EXPECT_CALL(*mock_libssh, ssh_channel_get_session(fake_channel))
            .WillRepeatedly(Return(fake_session));
        EXPECT_CALL(*mock_libssh, ssh_get_fd(fake_session))
            .WillRepeatedly(Return(static_cast<socket_t>(INVALID_SOCKET)));
    }

    ~TestWindowsConsole() override
    {
        SetStdHandle(STD_OUTPUT_HANDLE, original_stdout);
        SetStdHandle(STD_ERROR_HANDLE, original_stderr);

        for (auto handle : {out_read, out_write, err_read, err_write})
            CloseHandle(handle);
    }

    std::unique_ptr<mp::WindowsConsole> make_console()
    {
        return std::make_unique<mp::WindowsConsole>(fake_channel, &terminal);
    }

    const HANDLE original_stdout{GetStdHandle(STD_OUTPUT_HANDLE)};
    const HANDLE original_stderr{GetStdHandle(STD_ERROR_HANDLE)};
    HANDLE out_read{nullptr};
    HANDLE out_write{nullptr};
    HANDLE err_read{nullptr};
    HANDLE err_write{nullptr};

    ssh_channel fake_channel{reinterpret_cast<ssh_channel>(0xdeadbeefdeadbeef)};
    ssh_session fake_session{reinterpret_cast<ssh_session>(0xbeefdeadbeefdead)};

    mpt::MockLibssh::GuardedMock libssh_guard{mpt::MockLibssh::inject<StrictMock>()};
    mpt::MockLibssh* mock_libssh = libssh_guard.first;

    mp::WindowsTerminal terminal;
};
} // namespace

TEST_F(TestWindowsConsole, writeConsoleDrainsBufferedDataWithoutWaitingOnSocket)
{
    const std::string first(chunk, 'a');
    const std::string second(100, 'b');

    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 0))
        .WillOnce(read_returning(first))
        .WillOnce(read_returning(second));

    auto console = make_console();
    console->write_console();
    console->write_console();

    EXPECT_EQ(read_available(out_read), first + second);
    EXPECT_EQ(read_available(err_read), "");
}

TEST_F(TestWindowsConsole, writeConsoleWritesStderrWhenStdoutHasNoData)
{
    const std::string data{"some error"};

    InSequence seq;
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 0))
        .WillOnce(Return(0));
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 1))
        .WillOnce(read_returning(data));

    auto console = make_console();
    console->write_console();

    EXPECT_EQ(read_available(out_read), "");
    EXPECT_EQ(read_available(err_read), data);
}

TEST_F(TestWindowsConsole, writeConsoleWritesNothingWhenNoDataIsAvailable)
{
    InSequence seq;
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 0))
        .WillOnce(Return(0));
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 1))
        .WillOnce(Return(0));
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 0))
        .WillOnce(Return(0));
    EXPECT_CALL(*mock_libssh, ssh_channel_close).Times(0);

    auto console = make_console();
    console->write_console();

    EXPECT_EQ(read_available(out_read), "");
    EXPECT_EQ(read_available(err_read), "");
}

TEST_F(TestWindowsConsole, writeConsoleRechecksStdoutWhenStderrReadBuffersStdoutWithoutEof)
{
    const std::string data{"completed packet"};

    InSequence seq;
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 0))
        .WillOnce(Return(0));
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 1))
        .WillOnce(Return(0));
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 0))
        .WillOnce(read_returning(data));

    auto console = make_console();
    console->write_console();

    EXPECT_EQ(read_available(out_read), data);
    EXPECT_EQ(read_available(err_read), "");
}

TEST_F(TestWindowsConsole, writeConsoleWritesStderrWhenStdoutReturnsEof)
{
    const std::string data{"trailing error"};

    InSequence seq;
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 0))
        .WillOnce(Return(SSH_EOF));
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 1))
        .WillOnce(read_returning(data));
    EXPECT_CALL(*mock_libssh, ssh_channel_close).Times(0);

    auto console = make_console();
    console->write_console();

    EXPECT_EQ(read_available(out_read), "");
    EXPECT_EQ(read_available(err_read), data);
}

TEST_F(TestWindowsConsole, writeConsoleReturnsWithoutReadingStderrOrClosingOnError)
{
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 0))
        .WillOnce(Return(SSH_ERROR));
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 1)).Times(0);
    EXPECT_CALL(*mock_libssh, ssh_channel_close).Times(0);

    auto console = make_console();
    console->write_console();

    EXPECT_EQ(read_available(out_read), "");
    EXPECT_EQ(read_available(err_read), "");
}

TEST_F(TestWindowsConsole, writeConsoleDoesNotCloseChannelAtEofWhileDataIsUnread)
{
    const std::string data{"late output"};

    InSequence seq;
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 0))
        .WillOnce(Return(0));
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 1))
        .WillOnce(Return(SSH_EOF));
    EXPECT_CALL(*mock_libssh, ssh_channel_is_eof(fake_channel)).WillOnce(Return(0));
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 0))
        .WillOnce(read_returning(data));
    EXPECT_CALL(*mock_libssh, ssh_channel_close).Times(0);

    auto console = make_console();
    console->write_console();
    console->write_console();

    EXPECT_EQ(read_available(out_read), data);
}

TEST_F(TestWindowsConsole, writeConsoleClosesChannelAtEofWithNoUnreadData)
{
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 0))
        .WillOnce(Return(SSH_EOF));
    EXPECT_CALL(*mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, chunk, 1))
        .WillOnce(Return(SSH_EOF));
    EXPECT_CALL(*mock_libssh, ssh_channel_is_eof(fake_channel)).WillOnce(Return(1));
    EXPECT_CALL(*mock_libssh, ssh_channel_close(fake_channel)).WillOnce(Return(SSH_OK));

    auto console = make_console();
    console->write_console();

    EXPECT_EQ(read_available(out_read), "");
    EXPECT_EQ(read_available(err_read), "");
}
