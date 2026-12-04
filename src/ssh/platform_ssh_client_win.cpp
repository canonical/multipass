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

#include <multipass/logging/log.h>
#include <multipass/ssh/libssh_wrapper.h>
#include <multipass/ssh/platform_ssh_client.h>

#include <scope_guard.hpp>

// clang-format off
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <winsock2.h>
#include <windows.h>
// clang-format on

#include <algorithm>
#include <array>
#include <atomic>
#include <condition_variable>
#include <deque>
#include <mutex>
#include <span>
#include <string>
#include <thread>

namespace mp = multipass;
namespace mpl = multipass::logging;

namespace
{
constexpr auto category = "windows console";
constexpr auto term_type = "xterm-256color";
constexpr auto chunk = 4096u;
constexpr std::size_t max_queued_chunks = 16; // 64 KiB bounded STDIN backpressure
constexpr DWORD poll_timeout_ms = 50;

bool is_valid_handle(mp::Handle handle) noexcept
{
    return handle != nullptr && handle != INVALID_HANDLE_VALUE;
}

bool is_console_handle(mp::Handle handle, DWORD* mode_out = nullptr) noexcept
{
    DWORD mode = 0;
    if (!is_valid_handle(handle) || !GetConsoleMode(handle, &mode))
        return false;
    if (mode_out)
        *mode_out = mode;
    return true;
}

mp::PlatformSSHClient::ConsoleGeometry get_console_size(mp::Handle handle) noexcept
{
    CONSOLE_SCREEN_BUFFER_INFO sb_info{};
    if (!is_valid_handle(handle) || GetConsoleScreenBufferInfo(handle, &sb_info) == 0)
        return {0, 0};
    const SHORT columns = sb_info.srWindow.Right - sb_info.srWindow.Left + 1;
    const SHORT rows = sb_info.srWindow.Bottom - sb_info.srWindow.Top + 1;

    return {rows, columns}; // rows come before columns in ConsoleGeometry (unlike libssh)
}

class WinEvent
{
    // Wraps a Win32 kernel Event object (similar to eventfd in Linux)
    //  Can be waited with WaitForSingleObject and WaitForMultipleObjects
    // TODO@windows: aggregate all abstractions in one place
public:
    // Manual reset sets whether the Event stays signaled permanently after calling SetEvent, having
    // to be manually reset to non-signaled
    explicit WinEvent(bool manual_reset)
        : handle{CreateEventA(/*security=*/nullptr,
                              manual_reset ? TRUE : FALSE,
                              /*initial_state=*/FALSE,
                              /*name=*/nullptr)}
    {
    }
    ~WinEvent()
    {
        if (handle)
            CloseHandle(handle);
    }
    WinEvent(const WinEvent&) = delete;
    WinEvent& operator=(const WinEvent&) = delete;
    HANDLE get() const noexcept
    {
        return handle;
    }

private:
    HANDLE handle{nullptr};
};
} // namespace

struct mp::PlatformSSHClient::PlatformData
{
    mp::NativeHandles handles;
    bool cin_is_console{false};
    bool cout_is_console{false};
    bool cerr_is_console{false};
    DWORD console_input_mode{0};
    DWORD console_output_mode{0};

    ssh_channel channel;
    socket_t session_socket_fd{SSH_INVALID_SOCKET};
    ConsoleGeometry last_geometry{0, 0};

    WinEvent wake_event{false};      // auto-reset: wakes main SSH loop on stdin/resize/Ctrl+C
    WinEvent stop_event{true};       // manual-reset: wakes console WaitForMultipleObjects on exit
    WinEvent stdin_done_event{true}; // manual-reset: set when stdin_thread exits

    std::mutex queue_mutex;
    std::condition_variable queue_space_cv;
    std::deque<std::string> stdin_queue;
    std::size_t front_offset{0};
    bool stdin_eof{false};

    std::atomic<bool> resize_requested{false};
    std::atomic<bool> stop_requested{false};
    std::atomic<bool> ctrl_stop_requested{false};

    PlatformData(mp::NativeHandles handles, ssh_channel channel)
        : handles{handles},
          cin_is_console{is_console_handle(handles.cin, &console_input_mode)},
          cout_is_console{is_console_handle(handles.cout, &console_output_mode)},
          cerr_is_console{is_console_handle(handles.cerr)},
          channel{channel}
    {
    }

    bool enqueue_stdin(std::string&& data);
    void read_stdin();
    void read_pipe_stdin();
    void read_console_stdin();

    bool write_all_output(mp::Handle out_handle, bool is_console, const char* data, uint32_t len);
    bool drain_channel_output();
    bool flush_stdin_queue(bool& eof_sent);
    void update_ssh_pty_size();
};

namespace
{
std::mutex ctrl_handler_mutex;
mp::PlatformSSHClient::PlatformData* active_platform_data = nullptr;

// Windows does not interrupt an existing thread's stack like in Unix, it spawns a separate thread
// to run the handlers: no need for lock-free handlers
BOOL WINAPI console_ctrl_handler(DWORD ctrl_type)
{
    switch (ctrl_type)
    {
    case CTRL_C_EVENT:
    case CTRL_BREAK_EVENT:
    case CTRL_CLOSE_EVENT:
    {
        std::lock_guard lock{ctrl_handler_mutex};
        if (active_platform_data)
        {
            active_platform_data->ctrl_stop_requested.store(true, std::memory_order_release);
            SetEvent(active_platform_data->wake_event.get()); // Wake main thread
            return TRUE;
        }
        break;
    }
    default:
        break;
    }
    return FALSE;
}
} // namespace

bool mp::PlatformSSHClient::PlatformData::enqueue_stdin(std::string&& data)
{
    if (data.empty())
        return true;

    std::unique_lock lock{queue_mutex};
    queue_space_cv.wait(lock, [this] {
        return stdin_queue.size() < max_queued_chunks ||
               stop_requested.load(std::memory_order_acquire);
    });
    if (stop_requested.load(std::memory_order_acquire))
        return false;

    stdin_queue.push_back(std::move(data));
    lock.unlock();
    SetEvent(wake_event.get()); // Wake main thread from WaitForMultipleObjects
    return true;
}

void mp::PlatformSSHClient::PlatformData::read_stdin()
{
    auto done_guard = sg::make_scope_guard([this]() noexcept { SetEvent(stdin_done_event.get()); });
    // Give teardown a waitable kernel handle to detect stdin_thread finishing

    if (!is_valid_handle(handles.cin))
        return;

    if (cin_is_console)
        read_console_stdin();
    else
        read_pipe_stdin();
}

void mp::PlatformSSHClient::PlatformData::read_pipe_stdin()
{
    std::array<char, chunk> buffer;

    while (!stop_requested.load(std::memory_order_acquire))
    {
        DWORD bytes_read = 0;
        // Get bytes_read
        const BOOL ok = ReadFile(handles.cin,
                                 buffer.data(),
                                 chunk,
                                 &bytes_read,
                                 /*overlapped=*/nullptr);
        if (ok && bytes_read > 0)
        {
            // If false, stop_requested=false (see enqueue_stdin)
            if (!enqueue_stdin(std::string{buffer.data(), bytes_read}))
                break;
            continue;
        }

        const DWORD err = ok ? ERROR_SUCCESS : GetLastError();
        // Win32 EOF conditions
        if (ok /*file*/ || err == ERROR_BROKEN_PIPE /*anonymous pipes*/ ||
            err == ERROR_HANDLE_EOF /*file*/ || err == ERROR_NO_DATA /*named pipes*/)
        {
            {
                std::lock_guard lock{queue_mutex};
                stdin_eof = true;
            }
            SetEvent(wake_event.get());
            // Wake main thread from WaitForMultipleObjects to send SSH_EOF
            break;
        }
        if (err != ERROR_OPERATION_ABORTED && !stop_requested.load(std::memory_order_acquire))
            // Not cancelled by teardow
            mpl::warn(category, "Could not read standard input; error code: {}", err);
        break;
    }
}

void mp::PlatformSSHClient::PlatformData::read_console_stdin()
{
    std::array<INPUT_RECORD, chunk> input_records;
    const HANDLE wait_handles[2] = {handles.cin, stop_event.get()};

    while (!stop_requested.load(std::memory_order_acquire))
    {
        if (WaitForMultipleObjects(2, wait_handles, /*wait_all=*/FALSE, INFINITE) !=
            WAIT_OBJECT_0 /*+index=0*/)
            break; // stop_event signaled or wait failed

        DWORD num_records_read = 0;
        if (!ReadConsoleInputA(handles.cin, input_records.data(), chunk, &num_records_read))
        // Due to WindowsTerminal and setup_console(), we get VT escape sequences and UTF-8 bytes in
        // KeyEvent.uChar.AsciiChar
        {
            const DWORD err = GetLastError();
            if (err != ERROR_OPERATION_ABORTED && !stop_requested.load(std::memory_order_acquire))
                mpl::warn(category, "Could not read console input; error code: {}", err);
            break;
        }

        std::string text_buffer;
        text_buffer.reserve(num_records_read);
        for (const auto& record : std::span{input_records.data(), num_records_read})
        {
            switch (record.EventType)
            {
            case KEY_EVENT:
            {
                const auto& key_event = record.Event.KeyEvent;
                if (const auto chr = key_event.uChar.AsciiChar; key_event.bKeyDown && chr != '\0')
                    // Skip key releases and bare Shift/Ctrl/Alt
                    text_buffer.append(key_event.wRepeatCount, chr);
                break;
            }
            case WINDOW_BUFFER_SIZE_EVENT: // The size in this event isn't reliable in WT (see
                                           // microsoft/terminal#281)
                resize_requested.store(true, std::memory_order_release);
                SetEvent(wake_event.get()); // wake main thread for resize
                break;
            default:
                break;
            }
        }

        if (!text_buffer.empty() && !enqueue_stdin(std::move(text_buffer)))
            break;
    }
}

bool mp::PlatformSSHClient::PlatformData::write_all_output(mp::Handle out_handle,
                                                           bool is_console,
                                                           const char* data,
                                                           uint32_t len)
{
    if (!is_valid_handle(out_handle) || len == 0)
        return true;

    if (is_console)
    {
        DWORD written = 0;
        // UTF-8
        return WriteConsoleA(out_handle, data, len, &written, /*reserved=*/nullptr) != 0;
    }

    // Pipe/File only
    uint32_t total_written = 0;
    while (total_written < len)
    {
        DWORD written = 0;
        if (!WriteFile(out_handle,
                       data + total_written,
                       len - total_written,
                       &written,
                       /*overlapped=*/nullptr) ||
            written == 0)
            return false;
        total_written += written;
    }
    return true;
}

bool mp::PlatformSSHClient::PlatformData::drain_channel_output()
{
    std::array<char, chunk> buffer;
    bool read_any = false;

    do
    {
        read_any = false;
        for (int is_stderr : {0, 1})
        {
            const int num_bytes = MP_LIBSSH.ssh_channel_read_nonblocking(channel,
                                                                         buffer.data(),
                                                                         chunk,
                                                                         is_stderr);

            if (num_bytes > 0)
            {
                read_any = true;
                const mp::Handle target = is_stderr ? handles.cerr : handles.cout;
                const bool target_is_console = is_stderr ? cerr_is_console : cout_is_console;
                if (!write_all_output(target,
                                      target_is_console,
                                      buffer.data(),
                                      static_cast<uint32_t>(num_bytes)))
                {
                    MP_LIBSSH.ssh_channel_close(channel);
                    return false;
                }
            }
            else if (num_bytes == SSH_EOF || num_bytes == SSH_ERROR)
            {
                MP_LIBSSH.ssh_channel_close(channel);
                return false;
            }
        }
    } while (read_any);

    return true;
}

bool mp::PlatformSSHClient::PlatformData::flush_stdin_queue(bool& eof_sent)
{
    while (true)
    {
        const char* data_ptr = nullptr;
        uint32_t remaining = 0;
        {
            std::lock_guard lock{queue_mutex};
            if (stdin_queue.empty())
                break;
            const auto& front = stdin_queue.front();
            data_ptr = front.data() + front_offset;
            remaining = static_cast<uint32_t>(front.size() - front_offset);
        }

        const uint32_t window = MP_LIBSSH.ssh_channel_window_size(channel);
        if (window == 0)
            return true;

        const uint32_t to_write = (std::min)(remaining, window);
        const int written = MP_LIBSSH.ssh_channel_write(channel, data_ptr, to_write);

        if (written > 0)
        {
            bool popped = false;
            {
                std::lock_guard lock{queue_mutex};
                front_offset += static_cast<std::size_t>(written);
                if (front_offset >= stdin_queue.front().size())
                {
                    stdin_queue.pop_front();
                    front_offset = 0;
                    popped = true;
                }
            }
            if (popped)
                queue_space_cv.notify_one();
        }
        else if (written == 0 || written == SSH_AGAIN)
        {
            return true;
        }
        else
        {
            MP_LIBSSH.ssh_channel_close(channel);
            return false;
        }
    }

    if (!eof_sent)
    {
        bool should_send_eof = false;
        {
            std::lock_guard lock{queue_mutex};
            should_send_eof = stdin_queue.empty() && stdin_eof;
        }
        if (should_send_eof)
        {
            eof_sent = true;
            if (MP_LIBSSH.ssh_channel_send_eof(channel) == SSH_ERROR)
            {
                MP_LIBSSH.ssh_channel_close(channel);
                return false;
            }
        }
    }

    return true;
}

void mp::PlatformSSHClient::PlatformData::update_ssh_pty_size()
{
    const auto [rows, columns] = get_console_size(handles.cout);
    if (rows <= 0 || columns <= 0)
        return;

    if (last_geometry.columns != columns || last_geometry.rows != rows)
    {
        last_geometry.columns = columns;
        last_geometry.rows = rows;
        if (MP_LIBSSH.ssh_channel_change_pty_size(channel, columns, rows) != SSH_OK)
            mpl::info(category,
                      "Failed to resize remote pty to columns={}, rows={}",
                      columns,
                      rows);
    }
}

mp::PlatformSSHClient::PlatformSSHClient(mp::PlainSSHSession&& ssh_session_obj, Terminal* term)
    : PlainSSHClient{std::move(ssh_session_obj)},
      term{term},
      p_data{std::make_unique<PlatformData>(this->term->native_handles(), channel.get())},
      is_interactive{this->term->is_live()}
{
    setup_console();
}

mp::PlatformSSHClient::~PlatformSSHClient()
{
    // Previously called at the end of stdout_thread, which was not exception-safe
    restore_console();
    // Do NOT call FreeConsole(), detaches multipass.exe from caller's console
}

void mp::PlatformSSHClient::setup_console()
{
    if (is_interactive)
    {
        SetConsoleMode(p_data->handles.cin,
                       (p_data->console_input_mode & ~ENABLE_PROCESSED_INPUT & ~ENABLE_LINE_INPUT) |
                           ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_WINDOW_INPUT);
        SetConsoleMode(p_data->handles.cout,
                       p_data->console_output_mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);

        p_data->last_geometry = get_console_size(p_data->handles.cout);
        if (MP_LIBSSH.ssh_channel_request_pty_size(channel.get(),
                                                   term_type,
                                                   p_data->last_geometry.columns,
                                                   p_data->last_geometry.rows) != SSH_OK)
            mpl::trace(category,
                       "Failed to request pty size: columns={},rows={}",
                       p_data->last_geometry.columns,
                       p_data->last_geometry.rows);
    }
}

void mp::PlatformSSHClient::restore_console()
{
    if (is_interactive)
    {
        SetConsoleMode(p_data->handles.cin, p_data->console_input_mode);
        SetConsoleMode(p_data->handles.cout, p_data->console_output_mode);
    }
}

void mp::PlatformSSHClient::handle_ssh_events(ssh_session session)
{
    p_data->session_socket_fd = MP_LIBSSH.ssh_get_fd(session);
    const bool has_valid_socket = p_data->session_socket_fd != SSH_INVALID_SOCKET;

    if (!is_interactive)
    {
        std::lock_guard lock{ctrl_handler_mutex};
        active_platform_data = p_data.get();
        SetConsoleCtrlHandler(console_ctrl_handler, TRUE);
    }
    auto ctrl_guard = sg::make_scope_guard([this]() noexcept {
        if (!is_interactive)
        {
            SetConsoleCtrlHandler(console_ctrl_handler, FALSE);
            std::lock_guard lock{ctrl_handler_mutex};
            active_platform_data = nullptr;
        }
    });

    WSAEVENT socket_event = WSA_INVALID_EVENT;
    if (has_valid_socket)
    {
        // Create manual-reset event
        socket_event = WSACreateEvent();
        if (socket_event != WSA_INVALID_EVENT)
            // Tell Winsock to signal socket_event whenever socket data arrives, send buffer space
            // opens or the connection closes. Side-effect: socket is non-blocking
            WSAEventSelect(p_data->session_socket_fd, socket_event, FD_READ | FD_WRITE | FD_CLOSE);
    }
    // Put libssh channel in non-blocking mode to match
    MP_LIBSSH.ssh_channel_set_blocking(channel.get(), 0);

    auto blocking_guard = sg::make_scope_guard([this, has_valid_socket, socket_event]() noexcept {
        if (has_valid_socket && socket_event != WSA_INVALID_EVENT)
        {
            // Detach event
            WSAEventSelect(p_data->session_socket_fd,
                           /*event_object=*/nullptr,
                           /*network_events*/ 0);
            u_long non_blocking = 0;
            // Switch back to blocking FD
            ioctlsocket(p_data->session_socket_fd,
                        /*command=*/FIONBIO,
                        /*parameter_for_cmd=*/&non_blocking);
            WSACloseEvent(socket_event);
        }
        MP_LIBSSH.ssh_channel_set_blocking(channel.get(), 1);
    });

    std::thread stdin_thread{[this] { p_data->read_stdin(); }};
    auto stdin_guard = sg::make_scope_guard([this, &stdin_thread]() noexcept {
        p_data->stop_requested.store(true, std::memory_order_release);
        SetEvent(p_data->stop_event.get());
        p_data->queue_space_cv.notify_all();

        while (WaitForSingleObject(p_data->stdin_done_event.get(), /*milliseconds*/ 10) ==
               WAIT_TIMEOUT)
        {
            CancelSynchronousIo(stdin_thread.native_handle());
            if (is_valid_handle(p_data->handles.cin))
                CancelIoEx(p_data->handles.cin, /*overlapped=*/nullptr);
        }
        if (stdin_thread.joinable())
            stdin_thread.join();
    });

    bool eof_sent = false;
    while (MP_LIBSSH.ssh_channel_is_open(channel.get()) &&
           !MP_LIBSSH.ssh_channel_is_eof(channel.get()))
    {
        if (p_data->ctrl_stop_requested.load(std::memory_order_acquire))
        {
            MP_LIBSSH.ssh_channel_close(channel.get());
            break;
        }

        if (is_interactive && p_data->resize_requested.exchange(false, std::memory_order_acq_rel))
            p_data->update_ssh_pty_size();

        if (!p_data->drain_channel_output())
            break;

        if (!p_data->flush_stdin_queue(eof_sent))
            break;

        if (!MP_LIBSSH.ssh_channel_is_open(channel.get()) ||
            MP_LIBSSH.ssh_channel_is_eof(channel.get()))
            break;

        if (socket_event != WSA_INVALID_EVENT)
        {
            const HANDLE waits[2] = {p_data->wake_event.get(), socket_event};
            if (WaitForMultipleObjects(2, waits, FALSE, poll_timeout_ms) == WAIT_OBJECT_0 + 1)
            {
                WSANETWORKEVENTS net_events{};
                // Atomically fetch Winsock's FD_* flags and reset socket_event manually
                WSAEnumNetworkEvents(p_data->session_socket_fd, socket_event, &net_events);
            }
        }
        else
        {
            WaitForSingleObject(p_data->wake_event.get(), 10);
        }
    }
}
