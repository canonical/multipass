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

#pragma once

#include <multipass/console.h>

#include <libssh/libssh.h>

#include <mutex>

#include <windows.h>

class Socket;

namespace multipass
{
class WindowsTerminal;

class WindowsConsoleSessionEvent
{
public:
    using EventFactory = HANDLE (*)();

    WindowsConsoleSessionEvent();
    explicit WindowsConsoleSessionEvent(EventFactory event_factory);
    ~WindowsConsoleSessionEvent();

    WindowsConsoleSessionEvent(const WindowsConsoleSessionEvent&) = delete;
    WindowsConsoleSessionEvent& operator=(const WindowsConsoleSessionEvent&) = delete;

    DWORD wait_for_input(HANDLE input_handle,
                         bool input_is_console,
                         DWORD timeout = INFINITE) const;
    void signal() const;
    HANDLE native_handle() const;

private:
    HANDLE event_handle{nullptr};
};

class WindowsConsole final : public Console
{
public:
    WindowsConsole(ssh_channel channel, WindowsTerminal* term);
    ~WindowsConsole() override = default;

    void read_console() override;
    void write_console() override;
    void signal_session_finished() override;
    void exit_console() override;

    void handle_runtime_events() override {};

private:
    void setup_console();
    void restore_console();
    void update_ssh_pty_size();

    bool interactive{false};
    HANDLE input_handle;
    bool input_is_console{false};
    HANDLE output_handle;
    HANDLE error_handle;
    DWORD console_input_mode;
    DWORD console_output_mode;
    ssh_channel channel;
    socket_t session_socket_fd;
    ConsoleGeometry last_geometry;
    WindowsConsoleSessionEvent session_finished_event;
    mutable std::mutex ssh_mutex;
};
} // namespace multipass
