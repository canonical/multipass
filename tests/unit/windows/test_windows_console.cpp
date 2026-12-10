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

#include "../mock_ssh_test_fixture.h"
#include "platform/console/windows_console.h"
#include "../stub_ssh_key_provider.h"

#include <gtest/gtest.h>

#include <multipass/ssh/plain_ssh_session.h>
#include <multipass/ssh/ssh_client.h>

#include <atomic>
#include <chrono>
#include <condition_variable>
#include <future>
#include <memory>
#include <mutex>
#include <stdexcept>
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
        state->input_wait_result =
            session_finished_event.wait_for_input(input_handle, true, 1000);
        state->input_loop_returned.store(true);
    }

    void write_console() override
    {
        std::unique_lock lock{state->mutex};
        if (!state->input_wait_started_cv.wait_for(
                lock, std::chrono::milliseconds{1000}, [this] { return state->input_wait_started; }))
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
    REPLACE(ssh_channel_is_eof, [state](auto...) {
        return state->remote_command_finished.load() ? 1 : 0;
    });
    REPLACE(ssh_channel_get_exit_state,
            [](ssh_channel_struct*, unsigned int* exit_status, char**, int*) {
                *exit_status = 0;
                return SSH_OK;
            });

    const auto caller_thread = std::this_thread::get_id();
    mp::SSHClient client{
        std::make_unique<mp::PlainSSHSession>("a", 42, "ubuntu", key_provider),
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

TEST(WindowsConsoleSessionEvent, throwsWhenEventCreationFails)
{
    EXPECT_THROW(multipass::WindowsConsoleSessionEvent{fail_to_create_event}, std::runtime_error);
}

TEST(WindowsConsoleSessionEvent, closesEventHandleOnDestruction)
{
    DWORD initial_handle_count{};
    ASSERT_TRUE(GetProcessHandleCount(GetCurrentProcess(), &initial_handle_count));

    {
        multipass::WindowsConsoleSessionEvent session_event;
        DWORD handle_count{};
        ASSERT_TRUE(GetProcessHandleCount(GetCurrentProcess(), &handle_count));
        EXPECT_EQ(handle_count, initial_handle_count + 1);
    }

    DWORD final_handle_count{};
    ASSERT_TRUE(GetProcessHandleCount(GetCurrentProcess(), &final_handle_count));
    EXPECT_EQ(final_handle_count, initial_handle_count);
}
