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

#include "platform/console/windows_console.h"

#include <gtest/gtest.h>

#include <chrono>
#include <future>
#include <stdexcept>

namespace
{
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

    EXPECT_EQ(session_event.wait_for_input(input_event.get(), true), WAIT_OBJECT_0 + 1);
}

TEST(WindowsConsoleSessionEvent, throwsWhenEventCreationFails)
{
    EXPECT_THROW(multipass::WindowsConsoleSessionEvent{fail_to_create_event}, std::runtime_error);
}

TEST(WindowsConsoleSessionEvent, closesEventHandleOnDestruction)
{
    HANDLE event_handle;
    {
        multipass::WindowsConsoleSessionEvent session_event;
        event_handle = session_event.native_handle();

        DWORD flags{};
        ASSERT_TRUE(GetHandleInformation(event_handle, &flags));
    }

    DWORD flags{};
    EXPECT_FALSE(GetHandleInformation(event_handle, &flags));
}
