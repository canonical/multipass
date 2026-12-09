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

#include <multipass/exceptions/exitless_sshprocess_exceptions.h>
#include <multipass/exceptions/ssh_exception.h>
#include <multipass/format.h>
#include <multipass/logging/log_location.h>
#include <multipass/ssh/libssh_wrapper.h>
#include <multipass/ssh/plain_ssh_process.h>
#include <multipass/ssh/ssh_signal.h>
#include <multipass/ssh/throw_on_error.h>
#include <multipass/top_catch_all.h>

#include <libssh/callbacks.h>
#include <libssh/libssh.h>

#include <array>
#include <cerrno>
#include <cstring>
#include <functional>
#include <sstream>

namespace mp = multipass;
namespace mpl = multipass::logging;

namespace
{
constexpr auto category = "ssh process";

using EventUPtr = std::unique_ptr<ssh_event_struct, void (*)(ssh_event)>;

EventUPtr make_session_event(ssh_session raw_session, const std::string& cmd)
{
    EventUPtr event{MP_LIBSSH.ssh_event_new(), [](ssh_event e) { MP_LIBSSH.ssh_event_free(e); }};

    std::optional<std::string> err = std::nullopt;
    if (!event)
        err = "could not allocate a libssh event context";
    else if (MP_LIBSSH.ssh_event_add_session(event.get(), raw_session) != SSH_OK)
    {
        const auto raw_err = MP_LIBSSH.ssh_get_error(raw_session);
        err = fmt::format("could not add a libssh event context to the SSH session: {}",
                          raw_err && *raw_err ? raw_err : "no detail");
    }

    if (err.has_value())
    {
        throw mp::SSHProcessExitError{cmd, err.value()};
    }

    return event;
}
} // namespace

void mp::PlainSSHProcess::ChannelDeleter::operator()(ssh_channel chan) const noexcept
{
    MP_LIBSSH.ssh_channel_free(chan);
}

mp::PlainSSHProcess::ChannelUPtr mp::PlainSSHProcess::make_channel(ssh_session raw_session,
                                                                   const std::string& cmd,
                                                                   ssh_channel_callbacks cb)
{
    assert(raw_session && "precondition - need an actual session");

    if (!MP_LIBSSH.ssh_is_connected(raw_session))
        throw SSHException(fmt::format(
            "unable to create a channel for remote process: '{}', the SSH session is not connected",
            cmd));

    ChannelUPtr channel{MP_LIBSSH.ssh_channel_new(raw_session)};
    // Add callbacks before traffic is open
    SSH::throw_on_error(channel,
                        raw_session,
                        fmt::format("[{}] failed to add channel callbacks", category).c_str(),
                        std::bind_front(&Libssh::ssh_add_channel_callbacks, &Libssh::instance()),
                        cb);
    SSH::throw_on_error(channel,
                        raw_session,
                        fmt::format("[{}] failed to open session channel", category).c_str(),
                        std::bind_front(&Libssh::ssh_channel_open_session, &Libssh::instance()));
    SSH::throw_on_error(channel,
                        raw_session,
                        fmt::format("[{}] exec request failed", category).c_str(),
                        std::bind_front(&Libssh::ssh_channel_request_exec, &Libssh::instance()),
                        cmd.c_str());
    return channel;
}

mp::PlainSSHProcess::PlainSSHProcess(ssh_session raw_session,
                                     const std::string& cmd,
                                     std::unique_lock<std::mutex> session_lock)
    : session_lock{std::move(session_lock)}, // this is held until dtor, exit_code, borrow_channel,
                                             // or release_channel
      raw_session{raw_session},
      cmd{cmd},
      cb{make_channel_callbacks()},
      channel{make_channel(raw_session, cmd, cb.get())}
{
    assert(this->session_lock.owns_lock());
}

mp::PlainSSHProcess::~PlainSSHProcess()
{
    if (channel) // TODO@sftp remove
        MP_LIBSSH.ssh_remove_channel_callbacks(channel.get(), cb.get());
}

mp::PlainSSHProcess::ChannelCallbacksUPtr mp::PlainSSHProcess::make_channel_callbacks()
{
    auto local_cb = std::make_unique<ssh_channel_callbacks_struct>();
    MP_LIBSSH.ssh_callbacks_initialize(local_cb.get());
    local_cb->channel_exit_status_function = &PlainSSHProcess::channel_exit_status_cb;
    local_cb->channel_exit_signal_function = &PlainSSHProcess::channel_exit_signal_cb;
    local_cb->channel_eof_function = &PlainSSHProcess::channel_eof_cb;
    local_cb->channel_close_function = &PlainSSHProcess::channel_close_cb;

    local_cb->userdata = this;
    return local_cb;
}

void mp::PlainSSHProcess::channel_exit_status_cb(ssh_session,
                                                 ssh_channel,
                                                 int exit_status,
                                                 void* userdata) noexcept
{
    auto* process = static_cast<mp::PlainSSHProcess*>(userdata);
    process->exit_result = exit_status;
}

void mp::PlainSSHProcess::channel_exit_signal_cb(ssh_session,
                                                 ssh_channel,
                                                 const char* signal,
                                                 int,
                                                 const char*,
                                                 const char*,
                                                 void* userdata) noexcept
{
    auto* process = static_cast<mp::PlainSSHProcess*>(userdata);

    try
    {
        mpl::warn(category,
                  "{}: Process terminated by remote signal: SIG{}",
                  process->cmd,
                  signal ? signal : "UNKNOWN");
    }
    catch (...)
    {
        // There is no stack unwinding code in the libssh library (C-based), an exception during
        // logging will probably cause another exception if logging is attempted again, so in this
        // case there is a silent failure.
    }

    auto sig_code{mp::SSH::signal_to_exit_code(signal)};
    process->exit_result = sig_code;
}

void mp::PlainSSHProcess::channel_eof_cb(ssh_session, ssh_channel, void* userdata) noexcept
{
    auto* process = static_cast<mp::PlainSSHProcess*>(userdata);
    process->channel_eof = true;
}

void mp::PlainSSHProcess::channel_close_cb(ssh_session, ssh_channel, void* userdata) noexcept
{
    auto* process = static_cast<mp::PlainSSHProcess*>(userdata);
    process->channel_closed = true;
    process->channel_eof = true;
}

bool mp::PlainSSHProcess::exit_recognized(std::chrono::milliseconds timeout)
{
    if (exit_result.has_value())
        return true;

    try
    {
        read_exit_code(timeout);
        return true;
    }
    catch (SSHProcessTimeoutException&)
    {
        return false;
    }
}

int mp::PlainSSHProcess::exit_code(std::chrono::milliseconds timeout)
{
    auto local_lock = std::move(session_lock); // unlock at the end
    if (exit_result.has_value())
        return *exit_result;

    read_exit_code(timeout);

    return *exit_result;
}

void mp::PlainSSHProcess::read_exit_code(std::chrono::milliseconds timeout)
{
    if (!channel) // TODO@sftp remove check
        throw SSHProcessExitError{cmd, "channel is null"};

    // Kept short-lived: the event takes over the session's socket until freed
    auto event = make_session_event(raw_session, cmd);

    auto deadline = std::chrono::steady_clock::now() + timeout;

    int rc{SSH_OK};
    while ((std::chrono::steady_clock::now() < deadline) && rc == SSH_OK &&
           !exit_result.has_value() && !channel_closed)
    {
        rc = MP_LIBSSH.ssh_event_dopoll(event.get(), timeout.count());
    }

    if (!exit_result.has_value())
    {
        if (channel_closed) // eof is ok
            throw SSHProcessExitError{cmd, "channel is closed with no exit status"};

        if (rc == SSH_ERROR)
        { // Polling failed for good (libssh already retries on EINTR)
            const auto err = fmt::format("ssh_event_dopoll failed: {}", std::strerror(errno));
            throw SSHProcessExitError{cmd, err};
        }

        // we expect SSH_AGAIN or SSH_OK (unchanged) when there is a timeout
        throw SSHProcessTimeoutException{cmd, timeout};
    }
}

std::string mp::PlainSSHProcess::read_std_output()
{
    return read_stream(StreamType::out);
}

std::string mp::PlainSSHProcess::read_std_error()
{
    return read_stream(StreamType::err);
}

const std::string& mp::PlainSSHProcess::get_cmd() const
{
    return cmd;
}

std::string mp::PlainSSHProcess::read_stream(StreamType type, int timeout)
{
    mpl::trace_location(category, "(type = {}, timeout = {})", static_cast<int>(type), timeout);

    // Do not check if the channel is closed, as there can still be stored output
    if (!channel) // TODO@sftp
    {
        mpl::trace_location(category, "null channel");
        return std::string();
    }

    std::stringstream output;
    std::array<char, 256> buffer;
    int num_bytes{0};
    const bool is_std_err = type == StreamType::err;
    do
    {
        num_bytes = MP_LIBSSH.ssh_channel_read_timeout(channel.get(),
                                                       buffer.data(),
                                                       buffer.size(),
                                                       is_std_err,
                                                       timeout);
        mpl::trace_location(category, "num_bytes = {}", num_bytes);
        if (num_bytes < 0)
        {
            // Latest libssh now returns an error if the channel has been closed instead of
            // returning 0 bytes
            if (channel_closed)
            {
                mpl::trace_location(category, "channel closed");
                return output.str();
            }

            throw mp::SSHException(
                fmt::format("error while reading ssh channel for remote process '{}' - error: {}",
                            cmd,
                            num_bytes));
        }
        output.write(buffer.data(), num_bytes);
    } while (num_bytes > 0);

    return output.str();
}

ssh_channel mp::PlainSSHProcess::borrow_channel(
    const PrivatePassProvider<PlainSftpServerSession>::PrivatePass&)
{
    auto local_lock = std::move(session_lock); // released at end; caller gets a non-owning handle
    return channel.get();
}

ssh_channel mp::PlainSSHProcess::release_channel() // TODO@sftp remove entirely
{
    // TODO@vsock: Remove function
    //  released at the end; callers are on their own to ensure thread safety
    auto local_lock = std::move(session_lock);
    // return channel.release();
    return channel.get(); // Temporary fix
}
