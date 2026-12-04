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
#include "disabling_macros.h"
#include "mock_libssh.h"
#include "mock_logger.h"
#include "mock_terminal.h"
#include "stub_ssh_key_provider.h"
#include "stub_terminal.h"

#include <multipass/cli/return_codes.h>
#include <multipass/ssh/client_ssh_factory.h>
#include <multipass/ssh/plain_ssh_session.h>
#include <multipass/ssh/platform_ssh_client.h>

#include <sstream>

#ifndef _WIN32
#include <fcntl.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <unistd.h>
#else
#include <windows.h>
#include <algorithm>
#include <array>
#include <atomic>
#include <cstring>
#include <thread>
#endif

namespace mp = multipass;
namespace mpt = multipass::test;
namespace mpl = multipass::logging;
using namespace testing;

namespace
{
constexpr auto vm_ok = static_cast<mp::VMReturnCode>(0);

struct SSHClient : public Test
{
    SSHClient()
    {
        ON_CALL(mock_libssh, ssh_new()).WillByDefault(Return(fake_session));
        ON_CALL(mock_libssh, ssh_options_set).WillByDefault(Return(SSH_OK));
        ON_CALL(mock_libssh, ssh_connect).WillByDefault(Return(SSH_OK));
        ON_CALL(mock_libssh, ssh_userauth_publickey).WillByDefault(Return(SSH_AUTH_SUCCESS));
        ON_CALL(mock_libssh, ssh_is_connected).WillByDefault(Return(1));
        ON_CALL(mock_libssh, ssh_get_fd).WillByDefault(Return(-1)); // no socket to shutdown
        ON_CALL(mock_libssh, ssh_get_error).WillByDefault(Return("mocked error"));
        ON_CALL(mock_libssh, ssh_channel_new).WillByDefault(Return(fake_channel));
        ON_CALL(mock_libssh, ssh_channel_open_session).WillByDefault(Return(SSH_OK));
        ON_CALL(mock_libssh, ssh_channel_request_exec).WillByDefault(Return(SSH_OK));
        ON_CALL(mock_libssh, ssh_channel_request_shell).WillByDefault(Return(SSH_OK));
        ON_CALL(mock_libssh, ssh_channel_is_open).WillByDefault(Return(1));
        ON_CALL(mock_libssh, ssh_channel_is_eof).WillByDefault(Return(1));
        ON_CALL(mock_libssh, ssh_channel_window_size).WillByDefault(Return(65536u));
        ON_CALL(mock_libssh, ssh_channel_send_eof).WillByDefault(Return(SSH_OK));
        expect_exit_state(0);
    }

    void expect_exit_state(uint32_t code, char* signal = nullptr)
    {
        ON_CALL(mock_libssh, ssh_channel_get_exit_state)
            .WillByDefault(DoAll(SetArgPointee<1>(code), SetArgPointee<2>(signal), Return(SSH_OK)));
    }

    mp::PlainSSHSession make_ssh_session() const
    {
        mp::SSHCoordinates coord{"ubuntu",
                                 key_provider.private_key_as_base64(),
                                 42,
                                 "theanswertoeverything",
                                 {}};
        return mp::PlainSSHSession{coord};
    }

    std::unique_ptr<mp::PlatformSSHClient> make_ssh_client()
    {
        return std::make_unique<mp::PlatformSSHClient>(make_ssh_session(), &term);
    }

    mpt::MockLibssh::GuardedMock guarded_mock = mpt::MockLibssh::inject<NiceMock>();
    mpt::MockLibssh& mock_libssh = *guarded_mock.first;

    constexpr static auto bad_addr = 0xdeadbeefdeadbeefull; // should reliably segfault on 32/64-bit
    ssh_session fake_session = reinterpret_cast<ssh_session>(bad_addr);
    ssh_channel fake_channel = reinterpret_cast<ssh_channel>(bad_addr);

    std::stringstream trash_stream;
    mpt::StubTerminal term{trash_stream, trash_stream, trash_stream};
    mpt::StubSSHKeyProvider key_provider;
};
} // namespace

TEST_F(SSHClient, standardCtorDoesNotThrow)
{
    EXPECT_NO_THROW(make_ssh_client());
}

TEST_F(SSHClient, clientFactoryMakesPlatformSSHClient)
{
    mp::SSHCoordinates coord{"ubuntu", key_provider.private_key_as_base64(), 42, "host", {}};

    auto client = MP_CLIENT_SSH_FACTORY.make_ssh_client(coord, &term);

    EXPECT_THAT(dynamic_cast<mp::PlatformSSHClient*>(client.get()), NotNull());
}

TEST_F(SSHClient, secondClientCannotBeCreatedWhileFirstIsAlive)
{
    auto client = make_ssh_client();

    EXPECT_THROW(make_ssh_client(), std::logic_error);
}

TEST_F(SSHClient, clientCanBeCreatedAgainAfterPreviousIsDestroyed)
{
    make_ssh_client();

    EXPECT_NO_THROW(make_ssh_client());
}

TEST_F(SSHClient, execSingleCommandReturnsOKNoFailure)
{
    auto client = make_ssh_client();

    EXPECT_CALL(mock_libssh, ssh_channel_request_exec(fake_channel, HasSubstr("foo")))
        .WillOnce(Return(SSH_OK));

    EXPECT_EQ(client->exec({{"foo"}}), vm_ok);
}

TEST_F(SSHClient, execMultipleCommandsChainsThemInOneRequest)
{
    auto client = make_ssh_client();

    EXPECT_CALL(mock_libssh,
                ssh_channel_request_exec(fake_channel, AllOf(HasSubstr("foo"), HasSubstr("&&"))))
        .WillOnce(Return(SSH_OK));

    EXPECT_EQ(client->exec({{"foo"}, {"bar"}}), vm_ok);
}

TEST_F(SSHClient, execReturnsErrorCodeOnFailure)
{
    constexpr int failure_code{1};
    auto client = make_ssh_client();
    expect_exit_state(failure_code);

    EXPECT_EQ(client->exec({{"foo"}}), static_cast<mp::VMReturnCode>(failure_code));
}

TEST_F(SSHClient, DISABLE_ON_WINDOWS(execPollingWorksAsExpected))
{
    auto client = make_ssh_client();

    EXPECT_CALL(mock_libssh, ssh_channel_is_eof(fake_channel))
        .WillOnce(Return(0))
        .WillRepeatedly(Return(1));
    EXPECT_CALL(mock_libssh, ssh_event_dopoll).Times(1).WillOnce(Return(SSH_OK));

    EXPECT_EQ(client->exec({{"foo"}}), vm_ok);
}

TEST_F(SSHClient, throwsWhenUnableToOpenSession)
{
    EXPECT_CALL(mock_libssh, ssh_channel_open_session(fake_channel)).WillOnce(Return(SSH_ERROR));

    EXPECT_THROW(make_ssh_client(), std::runtime_error);
}

TEST_F(SSHClient, openShellRequestsAShell)
{
    auto client = make_ssh_client();

    EXPECT_CALL(mock_libssh, ssh_channel_request_shell(fake_channel)).WillOnce(Return(SSH_OK));
    EXPECT_CALL(mock_libssh, ssh_channel_request_exec).Times(0);

    EXPECT_EQ(client->open_shell(), vm_ok);
}

TEST_F(SSHClient, throwWhenRequestShellFails)
{
    auto client = make_ssh_client();
    EXPECT_CALL(mock_libssh, ssh_channel_request_shell).WillOnce(Return(SSH_ERROR));

    EXPECT_THROW(client->open_shell(), std::runtime_error);
}

TEST_F(SSHClient, throwWhenRequestExecFails)
{
    auto client = make_ssh_client();
    EXPECT_CALL(mock_libssh, ssh_channel_request_exec).WillOnce(Return(SSH_ERROR));

    EXPECT_THROW(client->exec({{"foo"}}), std::runtime_error);
}

TEST_F(SSHClient, throwWhenExitStateCannotBeObtained)
{
    auto client = make_ssh_client();
    EXPECT_CALL(mock_libssh, ssh_channel_get_exit_state).WillOnce(Return(SSH_ERROR));

    EXPECT_THROW(client->exec({{"foo"}}), std::runtime_error);
}

TEST_F(SSHClient, logSignalTerminationFromExitState)
{
    constexpr int failure_code{128 + 2}; // SIGINT exit status
    auto client = make_ssh_client();
    char signal[] = "INT";
    expect_exit_state(failure_code, signal);

    EXPECT_CALL(mock_libssh, ssh_string_free_char(signal)).Times(1);

    auto logger_scope = mpt::MockLogger::inject();
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(mpl::Level::error, "Process terminated by signal: INT");

    EXPECT_EQ(client->exec({{"foo"}}), static_cast<mp::VMReturnCode>(failure_code));
}

TEST_F(SSHClient, clientCanBeCreatedAgainAfterConstructionThrows)
{
    EXPECT_CALL(mock_libssh, ssh_channel_open_session(fake_channel))
        .WillOnce(Return(SSH_ERROR))
        .WillOnce(Return(SSH_OK));
    EXPECT_THROW(make_ssh_client(), std::runtime_error);

    EXPECT_NO_THROW(make_ssh_client());
}

#ifndef _WIN32
namespace
{
struct SSHClientLiveTerminal : public SSHClient
{
    SSHClientLiveTerminal()
    {
        master = posix_openpt(O_RDWR | O_NOCTTY);
        EXPECT_GE(master, 0);
        EXPECT_EQ(grantpt(master), 0);
        EXPECT_EQ(unlockpt(master), 0);
        slave = open(ptsname(master), O_RDWR | O_NOCTTY);
        EXPECT_GE(slave, 0);

        winsize size{24, 80, 0, 0};
        EXPECT_EQ(ioctl(slave, TIOCSWINSZ, &size), 0);

        ON_CALL(mock_term, cin_is_live).WillByDefault(Return(true));
        ON_CALL(mock_term, cout_is_live).WillByDefault(Return(true));
        ON_CALL(mock_term, native_handles)
            .WillByDefault(Return(mp::NativeHandles{.cin = slave, .cout = slave, .cerr = slave}));
    }

    ~SSHClientLiveTerminal()
    {
        close(slave);
        close(master);
    }

    termios slave_attrs() const
    {
        termios attrs{};
        EXPECT_EQ(tcgetattr(slave, &attrs), 0);
        return attrs;
    }

    int master = -1;
    int slave = -1;
    NiceMock<mpt::MockTerminal> mock_term;
};
} // namespace

TEST_F(SSHClientLiveTerminal, requestsPtyWithLocalTerminalSize)
{
    EXPECT_CALL(mock_libssh, ssh_channel_request_pty_size(fake_channel, _, 80, 24))
        .WillOnce(Return(SSH_OK));

    mp::PlatformSSHClient client{make_ssh_session(), &mock_term};
}

TEST_F(SSHClientLiveTerminal, putsTerminalInRawModeAndRestoresItOnDestruction)
{
    const auto original = slave_attrs();
    ASSERT_TRUE(original.c_lflag & ICANON);

    {
        mp::PlatformSSHClient client{make_ssh_session(), &mock_term};
        EXPECT_FALSE(slave_attrs().c_lflag & (ICANON | ECHO));
    }

    const auto restored = slave_attrs();
    EXPECT_EQ(restored.c_lflag, original.c_lflag);
    EXPECT_EQ(restored.c_iflag, original.c_iflag);
    EXPECT_EQ(restored.c_oflag, original.c_oflag);
}

TEST_F(SSHClientLiveTerminal, nonLiveTerminalSkipsPtyRequestAndRawMode)
{
    ON_CALL(mock_term, cin_is_live).WillByDefault(Return(false));
    const auto original = slave_attrs();

    EXPECT_CALL(mock_libssh, ssh_channel_request_pty_size).Times(0);

    mp::PlatformSSHClient client{make_ssh_session(), &mock_term};

    EXPECT_EQ(slave_attrs().c_lflag, original.c_lflag);
}
#else
namespace
{
struct SSHClientWindowsPipe : public SSHClient
{
    SSHClientWindowsPipe()
    {
        EXPECT_TRUE(CreatePipe(&cin_read, &cin_write, nullptr, 0));
        EXPECT_TRUE(CreatePipe(&cout_read, &cout_write, nullptr, 0));

        ON_CALL(mock_term, cin_is_live).WillByDefault(Return(false));
        ON_CALL(mock_term, cout_is_live).WillByDefault(Return(false));
        ON_CALL(mock_term, native_handles)
            .WillByDefault(
                Return(mp::NativeHandles{.cin = cin_read, .cout = cout_write, .cerr = cout_write}));
    }

    ~SSHClientWindowsPipe() override
    {
        for (HANDLE* h : {&cin_read, &cin_write, &cout_read, &cout_write})
        {
            if (*h != nullptr && *h != INVALID_HANDLE_VALUE)
            {
                CloseHandle(*h);
                *h = INVALID_HANDLE_VALUE;
            }
        }
    }

    HANDLE cin_read{INVALID_HANDLE_VALUE};
    HANDLE cin_write{INVALID_HANDLE_VALUE};
    HANDLE cout_read{INVALID_HANDLE_VALUE};
    HANDLE cout_write{INVALID_HANDLE_VALUE};
    NiceMock<mpt::MockTerminal> mock_term;
};
} // namespace

TEST_F(SSHClientWindowsPipe, forwardsPipedStdinWithPartialWritesAndSendsEofOnPipeClose)
{
    std::string expected(10000, '\0');
    for (std::size_t i = 0; i < expected.size(); ++i)
        expected[i] = static_cast<char>(i & 0xFF);

    std::thread writer{[this, &expected] {
        DWORD written = 0;
        EXPECT_TRUE(WriteFile(cin_write,
                              expected.data(),
                              static_cast<DWORD>(expected.size()),
                              &written,
                              nullptr));
        EXPECT_EQ(written, expected.size());
        CloseHandle(cin_write);
        cin_write = INVALID_HANDLE_VALUE;
    }};

    std::string captured;
    std::atomic<int> remote_eof{0};

    ON_CALL(mock_libssh, ssh_channel_is_eof(fake_channel)).WillByDefault([&](ssh_channel) {
        return remote_eof.load();
    });
    ON_CALL(mock_libssh, ssh_channel_read_nonblocking).WillByDefault(Return(0));

    EXPECT_CALL(mock_libssh, ssh_channel_write(fake_channel, _, _))
        .WillRepeatedly([&](ssh_channel, const void* data, uint32_t len) {
            const uint32_t chunk_len = (std::min)(len, 1000u);
            captured.append(static_cast<const char*>(data), chunk_len);
            return static_cast<int>(chunk_len);
        });

    EXPECT_CALL(mock_libssh, ssh_channel_send_eof(fake_channel)).WillOnce([&](ssh_channel) {
        remote_eof.store(1);
        return SSH_OK;
    });

    mp::PlatformSSHClient client{make_ssh_session(), &mock_term};
    EXPECT_EQ(client.exec({{"cat"}}), vm_ok);
    writer.join();

    EXPECT_EQ(captured, expected);
}

TEST_F(SSHClientWindowsPipe, cancelsBlockedStdinReadWhenRemoteClosesFirst)
{
    std::atomic<int> polls{0};
    ON_CALL(mock_libssh, ssh_channel_is_eof(fake_channel)).WillByDefault([&](ssh_channel) {
        return polls.fetch_add(1) >= 2 ? 1 : 0;
    });
    ON_CALL(mock_libssh, ssh_channel_read_nonblocking).WillByDefault(Return(0));
    EXPECT_CALL(mock_libssh, ssh_channel_send_eof).Times(0);

    mp::PlatformSSHClient client{make_ssh_session(), &mock_term};
    EXPECT_EQ(client.exec({{"echo", "hi"}}), vm_ok);
}

TEST_F(SSHClientWindowsPipe, handlesInvalidStdinHandleAndDrainsStdout)
{
    ON_CALL(mock_term, native_handles)
        .WillByDefault(Return(mp::NativeHandles{.cin = INVALID_HANDLE_VALUE,
                                                .cout = cout_write,
                                                .cerr = cout_write}));

    const std::string payload = "hello from guest\n";
    bool sent = false;
    std::atomic<int> closed{0};

    ON_CALL(mock_libssh, ssh_channel_is_open(fake_channel)).WillByDefault([&](ssh_channel) {
        return closed.load() ? 0 : 1;
    });
    ON_CALL(mock_libssh, ssh_channel_is_eof(fake_channel)).WillByDefault(Return(0));
    ON_CALL(mock_libssh, ssh_channel_close(fake_channel)).WillByDefault([&](ssh_channel) {
        closed.store(1);
        return SSH_OK;
    });

    EXPECT_CALL(mock_libssh, ssh_channel_read_nonblocking(fake_channel, _, _, _))
        .WillRepeatedly([&](ssh_channel, void* dest, uint32_t count, int is_stderr) -> int {
            if (is_stderr == 0 && !sent)
            {
                sent = true;
                const auto n = (std::min)(count, static_cast<uint32_t>(payload.size()));
                std::memcpy(dest, payload.data(), n);
                return static_cast<int>(n);
            }
            return sent && is_stderr == 0 ? SSH_EOF : 0;
        });

    mp::PlatformSSHClient client{make_ssh_session(), &mock_term};
    EXPECT_EQ(client.exec({{"echo", "hello"}}), vm_ok);

    CloseHandle(cout_write);
    cout_write = INVALID_HANDLE_VALUE;

    std::array<char, 64> out_buf{};
    DWORD read_bytes = 0;
    ASSERT_TRUE(ReadFile(cout_read,
                         out_buf.data(),
                         static_cast<DWORD>(out_buf.size()),
                         &read_bytes,
                         nullptr));
    EXPECT_EQ((std::string{out_buf.data(), read_bytes}), payload);
}
#endif
