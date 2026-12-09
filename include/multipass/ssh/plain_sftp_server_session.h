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

#include <multipass/private_pass_provider.h>
#include <multipass/ssh/plain_ssh_process.h>
#include <multipass/ssh/plain_ssh_session.h>
#include <multipass/sshfs_mount/sftp_server_session.h>

#include <atomic>
#include <chrono>
#include <string>

struct ssh_session_struct;
struct ssh_channel_struct;
struct sftp_session_struct;

namespace multipass
{
class SftpClientSteward;

/**
 * A concrete SftpServerSession backed by a remote SFTP client. It serves the SFTP protocol over an
 * SSH session to a client that is spawned on the guest, according to the specification provided by
 * an SftpClientSteward.
 */
class PlainSftpServerSession : public SftpServerSession,
                               public PrivatePassProvider<PlainSftpServerSession>
{
public:
    /**
     * Interval at which #next_message polls for new messages while waiting for one to arrive.
     * Using int underneath: that is perfectly enough for intent and it is what libssh expects.
     */
    constexpr static std::chrono::duration<int, std::milli> poll_interval{250};

    /**
     * Consume an SSH session to serve SFTP to a remote client over it.
     *
     * @param ssh_session_obj The SSH session to serve on, which this consumes.
     * @see SSHSession::make_sftp_server_session for the semantics of the remaining params.
     */
    PlainSftpServerSession(PlainSSHSession&& ssh_session_obj,
                           const SftpClientSteward& client_steward,
                           const std::string& source,
                           const std::string& target);
    ~PlainSftpServerSession() override;

    PlainSftpServerSession(const PlainSftpServerSession&) = delete;
    PlainSftpServerSession& operator=(const PlainSftpServerSession&) = delete;

    // Make class final before enabling these
    PlainSftpServerSession(PlainSftpServerSession&&) = delete;
    PlainSftpServerSession& operator=(PlainSftpServerSession&&) = delete;

    /**
     * @copydoc SftpServerSession::request_stop
     *
     * This will typically take up to #poll_interval to take effect, but it can take longer if:
     * @li reading a single SFTP message takes longer, e.g. because it arrives in chunks that are
     * slow to complete
     * @li the reading thread is delayed in being scheduled
     * @li a keepalive is in flight, which is bounded by the SSH session timeout
     */
    void request_stop() noexcept override;

    std::unique_ptr<SftpMessage> next_message() override;

    /**
     * @copydoc SftpServerSession::renew_client
     *
     * This runs a new client in the guest, over the SSH session that this already holds.
     */
    void renew_client() override;

    /**
     * @copydoc SftpServerSession::client_exit_code
     *
     * This waits briefly for the client process's exit status, reporting no exit code when that
     * does not come through in time.
     */
    std::optional<int> client_exit_code() override;

private:
    using ssh_channel = ssh_channel_struct*;
    using ssh_session = ssh_session_struct*;
    using sftp_session = sftp_session_struct*;

    struct RawSftpSessionDeleter
    {
        void operator()(sftp_session session) const noexcept;
    };
    using RawSftpSessionUptr = std::unique_ptr<sftp_session_struct, RawSftpSessionDeleter>;

    static RawSftpSessionUptr make_raw_sftp_session(ssh_session raw_session, ssh_channel channel);

    /**
     * Run a new client in the guest and serve a new SFTP session to it.
     *
     * @pre No client of this session is currently running.
     */
    void spawn_client();

    /**
     * Tear down the current SFTP session and its client, if any.
     */
    void drop_client() noexcept;

    PlainSSHSession plain_ssh_session;
    const SftpClientSteward& client_steward;
    const std::string source;
    const std::string client_cmd;
    std::unique_ptr<PlainSSHProcess> client_process;
    RawSftpSessionUptr raw_sftp_session;
    std::atomic<bool> stop_requested{false};
};
} // namespace multipass
