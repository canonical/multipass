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
 */

#include "../mock_libssh.h"
#include "../mock_ssh_test_fixture.h"
#include "../stub_ssh_key_provider.h"
#include "platform/console/windows_console.h"
#include "platform/console/windows_terminal.h"

#include <gtest/gtest.h>

#include <multipass/ssh/plain_ssh_session.h>
#include <multipass/ssh/ssh_client.h>

#include <array>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <future>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <utility>

namespace
{
namespace mp = multipass;
namespace mpt = multipass::test;

HANDLE fail_to_create_event()
{
    return nullptr;
}

HANDLE created_event{nullptr};

HANDLE create_and_record_event()
{
    created_event = CreateEvent(nullptr, TRUE, FALSE, nullptr);
    return created_event;
}

class NonInteractiveWindowsTerminal final : public mp::WindowsTerminal
{
public:
    bool cout_is_live() const override
    {
        return false;
    }
};

class ScopedHandle
{
public:
    explicit ScopedHandle(HANDLE handle) : handle{handle}
    {
    }

    ~ScopedHandle()
    {
        if (handle)
            CloseHandle(handle);
    }

    HANDLE get() const
    {
        return handle;
    }

private:
    HANDLE handle;
};

struct SessionShutdownState
{
    std::atomic_bool remote_command_finished{false};
    std::atomic_bool completion_signalled{false};
    std::atomic_bool input_loop_returned{false};
    std::atomic_bool writer_timed_out{false};
    std::atomic_bool teardown_after_input_returned{false};
    std::mutex mutex;
    std::condition_variable input_wait_started_cv;
    bool input_wait_started{false};
    DWORD input_wait_result{WAIT_FAILED};
    std::thread::id teardown_thread;
};

class SessionShutdownConsole final : public mp::Console
{
public:
    SessionShutdownConsole(std::shared_ptr<SessionShutdownState> state, HANDLE input_handle)
        : state{std::move(state)}, input_handle{input_handle}
    {
    }

    void read_console() override
    {
        {
            std::lock_guard lock{state->mutex};
            state->input_wait_started = true;
        }
        state->input_wait_started_cv.notify_one();
        state->input_wait_result = session_finished_event.wait_for_input(input_handle, true, 1000);
        state->input_loop_returned.store(true);
    }

    void write_console() override
    {
        std::unique_lock lock{state->mutex};
        if (!state->input_wait_started_cv.wait_for(lock, std::chrono::milliseconds{1000}, [this] {
                return state->input_wait_started;
            }))
            state->writer_timed_out.store(true);

        state->remote_command_finished.store(true);
    }

    void signal_session_finished() override
    {
        session_finished_event.signal();
        state->completion_signalled.store(true);
    }

    void exit_console() override
    {
        state->teardown_after_input_returned.store(state->input_loop_returned.load());
        state->teardown_thread = std::this_thread::get_id();
    }

    void handle_runtime_events() override
    {
    }

private:
    std::shared_ptr<SessionShutdownState> state;
    HANDLE input_handle;
    mp::WindowsConsoleSessionEvent session_finished_event;
};
} // namespace

TEST(WindowsConsoleSessionEvent, completionSignalReleasesInputWait)
{
    multipass::WindowsConsoleSessionEvent session_event;
    ScopedHandle input_event{CreateEvent(nullptr, TRUE, FALSE, nullptr)};
    ASSERT_NE(input_event.get(), nullptr);

    auto wait_result = std::async(std::launch::async, [&] {
        return session_event.wait_for_input(input_event.get(), true, 1000);
    });

    const auto wait_status = wait_result.wait_for(std::chrono::milliseconds{50});
    session_event.signal();

    EXPECT_EQ(wait_status, std::future_status::timeout);
    EXPECT_EQ(wait_result.get(), WAIT_OBJECT_0);
}

TEST(WindowsConsoleSessionEvent, consoleInputReleasesInputWait)
{
    multipass::WindowsConsoleSessionEvent session_event;
    ScopedHandle input_event{CreateEvent(nullptr, TRUE, TRUE, nullptr)};
    ASSERT_NE(input_event.get(), nullptr);

    EXPECT_EQ(session_event.wait_for_input(input_event.get(), true, 1000), WAIT_OBJECT_0 + 1);
}

TEST(SSHClientWindowsConsole, completionWakesIdleInputBeforeConsoleTeardown)
{
    mpt::MockSSHTestFixture mock_ssh_test_fixture;
    mpt::StubSSHKeyProvider key_provider;
    auto state = std::make_shared<SessionShutdownState>();
    ScopedHandle input_event{CreateEvent(nullptr, TRUE, FALSE, nullptr)};
    ASSERT_NE(input_event.get(), nullptr);

    REPLACE(ssh_channel_is_open, [](auto...) { return 1; });
    REPLACE(ssh_channel_is_eof,
            [state](auto...) { return state->remote_command_finished.load() ? 1 : 0; });
    REPLACE(ssh_channel_get_exit_state,
            [](ssh_channel_struct*, unsigned int* exit_status, char**, int*) {
                *exit_status = 0;
                return SSH_OK;
            });

    const auto caller_thread = std::this_thread::get_id();
    mp::SSHClient client{std::make_unique<mp::PlainSSHSession>("a", 42, "ubuntu", key_provider),
                         [state, input_handle = input_event.get()](auto) {
                             return std::make_unique<SessionShutdownConsole>(state, input_handle);
                         }};

    EXPECT_EQ(client.exec({{"echo", "done"}}), 0);
    EXPECT_FALSE(state->writer_timed_out.load());
    EXPECT_EQ(state->input_wait_result, WAIT_OBJECT_0);
    EXPECT_TRUE(state->completion_signalled.load());
    EXPECT_TRUE(state->input_loop_returned.load());
    EXPECT_TRUE(state->teardown_after_input_returned.load());
    EXPECT_EQ(state->teardown_thread, caller_thread);
}

TEST(WindowsConsole, idleConsoleInputReturnsWhenSessionFinishes)
{
    std::array<wchar_t, MAX_PATH> executable_path{};
    const auto path_length = GetModuleFileNameW(nullptr,
                                                executable_path.data(),
                                                static_cast<DWORD>(executable_path.size()));
    ASSERT_GT(path_length, 0);
    ASSERT_LT(path_length, executable_path.size());

    std::wstring command_line{L"\""};
    command_line.append(executable_path.data(), path_length);
    command_line +=
        L"\" --gtest_filter=WindowsConsole.DISABLED_nativeConsoleInputReturnsWhenSessionFinishes "
        L"--gtest_also_run_disabled_tests";

    STARTUPINFOW startup_info{};
    startup_info.cb = sizeof(startup_info);
    startup_info.dwFlags = STARTF_USESHOWWINDOW;
    startup_info.wShowWindow = SW_HIDE;
    PROCESS_INFORMATION process_info{};

    ASSERT_TRUE(CreateProcessW(executable_path.data(),
                               command_line.data(),
                               nullptr,
                               nullptr,
                               FALSE,
                               CREATE_NEW_CONSOLE,
                               nullptr,
                               nullptr,
                               &startup_info,
                               &process_info))
        << "Could not start isolated Windows console test process: " << GetLastError();

    ScopedHandle child_process{process_info.hProcess};
    ScopedHandle child_thread{process_info.hThread};

    const auto wait_result = WaitForSingleObject(child_process.get(), 5000);
    if (wait_result == WAIT_TIMEOUT)
    {
        TerminateProcess(child_process.get(), 1);
        WaitForSingleObject(child_process.get(), INFINITE);
    }

    ASSERT_EQ(wait_result, WAIT_OBJECT_0) << "Native console regression test timed out";

    DWORD exit_code{};
    ASSERT_TRUE(GetExitCodeProcess(child_process.get(), &exit_code));
    EXPECT_EQ(exit_code, 0);
}

TEST(WindowsConsole, DISABLED_nativeConsoleInputReturnsWhenSessionFinishes)
{
    // Run this body in a child process with its own console so a blocked input loop cannot hang
    // the main unit-test process.
    DWORD input_mode{};
    ASSERT_TRUE(GetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), &input_mode));

    auto [mock_libssh, libssh_guard] = mpt::MockLibssh::inject();
    ON_CALL(*mock_libssh, ssh_channel_get_session).WillByDefault([](auto...) {
        return static_cast<ssh_session>(nullptr);
    });
    ON_CALL(*mock_libssh, ssh_get_fd).WillByDefault([](auto...) {
        return static_cast<socket_t>(-1);
    });
    ON_CALL(*mock_libssh, ssh_channel_write).WillByDefault([](auto...) { return SSH_OK; });

    NonInteractiveWindowsTerminal terminal;
    mp::WindowsConsole console{nullptr, &terminal};
    auto input_loop = std::async(std::launch::async, [&] { console.read_console(); });

    const auto idle_status = input_loop.wait_for(std::chrono::milliseconds{50});
    console.signal_session_finished();
    const auto completion_status = input_loop.wait_for(std::chrono::seconds{1});

    EXPECT_EQ(idle_status, std::future_status::timeout);
    EXPECT_EQ(completion_status, std::future_status::ready);
    if (completion_status != std::future_status::ready)
        return;

    input_loop.get();
    console.exit_console();
}

TEST(WindowsConsoleSessionEvent, throwsWhenEventCreationFails)
{
    EXPECT_THROW(multipass::WindowsConsoleSessionEvent{fail_to_create_event}, std::runtime_error);
}

TEST(WindowsConsoleSessionEvent, closesEventHandleOnDestruction)
{
    {
        multipass::WindowsConsoleSessionEvent session_event{create_and_record_event};
        ASSERT_NE(created_event, nullptr);

        DWORD flags{};
        ASSERT_TRUE(GetHandleInformation(created_event, &flags));
    }

    DWORD flags{};
    SetLastError(ERROR_SUCCESS);
    EXPECT_FALSE(GetHandleInformation(created_event, &flags));
    EXPECT_EQ(GetLastError(), ERROR_INVALID_HANDLE);
}
