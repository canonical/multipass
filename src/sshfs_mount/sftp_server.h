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

#include <multipass/file_ops.h>
#include <multipass/id_mappings.h>
#include <multipass/recursive_dir_iterator.h>
#include <multipass/sshfs_mount/sftp_protocol.h>

#include <libssh/sftp.h>

#include <atomic>
#include <memory>
#include <optional>
#include <string_view>
#include <unordered_map>

#include <QFile>
#include <QFileInfo>

namespace multipass
{
class SftpMessage;
class SSHSession;
class SSHProcess; // TODO@sftp remove

class SftpServer
{
public:
    SftpServer(std::unique_ptr<SSHSession>&& ssh_session_obj,
               const std::string& source,
               const std::string& target,
               id_mappings&& gid_mappings,
               id_mappings&& uid_mappings,
               const std::string& sshfs_exec_line);
    SftpServer(SftpServer&& other);
    ~SftpServer();

    void run();
    void stop();

    // TODO@sftp remove
    using SSHSessionUptr = std::unique_ptr<ssh_session_struct, void (*)(ssh_session)>;
    using SftpSessionUptr = std::unique_ptr<sftp_session_struct, void (*)(sftp_session)>;
    using SSHFSProcUptr = std::unique_ptr<SSHProcess>;

private:
    void process_message(SftpMessage& msg, sftp_client_message raw_msg); // TODO@sftp drop raw
    SftpAttributes attr_from(const QFileInfo& file_info);
    std::optional<uint32_t> mapped_uid_for(const int uid);
    std::optional<uint32_t> mapped_gid_for(const int gid);
    std::optional<uint32_t> reverse_uid_for(const int uid);
    std::optional<uint32_t> reverse_gid_for(const int gid);
    bool has_uid_mapping_for(const int uid);
    bool has_gid_mapping_for(const int gid);
    bool has_reverse_uid_mapping_for(const int uid);
    bool has_reverse_gid_mapping_for(const int gid);
    bool has_id_mappings_for(const QFileInfo& file_info);
    bool validate_path(const fs::path& current_path, bool follows_symlinks) const;
    std::string host_to_guest_path(const fs::path& host_path) const;
    fs::path get_absolute_path(std::string_view path) const;
    fs::path get_absolute_path(const char* path) const; // TODO@sftp drop
    std::optional<fs::path> get_validated_path(sftp_client_message msg) const; // TODO@sftp drop
    std::optional<fs::path> get_validated_path(const SftpMessage& msg) const;
    std::optional<fs::path> get_validated_path(fs::path path, bool follows) const;

    // Each handler returns whether its reply was sent
    [[nodiscard]] int handle_close(sftp_client_message msg);
    [[nodiscard]] bool handle_fstat(SftpMessage& msg);
    [[nodiscard]] bool handle_mkdir(SftpMessage& msg);
    [[nodiscard]] bool handle_rmdir(SftpMessage& msg);
    [[nodiscard]] int handle_open(sftp_client_message msg);
    [[nodiscard]] bool handle_opendir(SftpMessage& msg);
    [[nodiscard]] int handle_read(sftp_client_message msg);
    [[nodiscard]] bool handle_readdir(SftpMessage& msg);
    [[nodiscard]] bool handle_readlink(SftpMessage& msg);
    [[nodiscard]] bool handle_realpath(SftpMessage& msg);
    [[nodiscard]] bool handle_remove(SftpMessage& msg);
    [[nodiscard]] bool handle_rename(SftpMessage& msg);
    [[nodiscard]] int handle_setstat(sftp_client_message msg);
    [[nodiscard]] bool handle_stat(SftpMessage& msg, bool follow);
    [[nodiscard]] bool handle_symlink(SftpMessage& msg);
    [[nodiscard]] int handle_write(sftp_client_message msg);
    [[nodiscard]] bool handle_extended(SftpMessage& msg);

    template <typename T>
    T* get_handle(sftp_client_message msg); // TODO@sftp drop
    template <typename T>
    T* get_handle(const SftpMessage& msg);
    template <typename T, typename Self>
    auto& open_handles(this Self& self); // the open handles of type T
    template <typename T>
    T* find_handle(void* id) const; // nullptr unless id is an open handle of type T
    template <typename T> // keeps native_handle open only if the client got a handle to it
    [[nodiscard]] bool reply_handle(SftpMessage& msg,
                                    std::unique_ptr<T> native_handle,
                                    std::string_view request);

    std::unique_ptr<SSHSession> ssh_session_obj; // TODO@sftp remove
    SSHFSProcUptr sshfs_process;                 // TODO@sftp remove
    SftpSessionUptr raw_sftp_session;            // TODO@sftp remove
    const std::filesystem::path source_path;
    const std::filesystem::path target_path;
    std::unordered_map<void*, std::unique_ptr<NamedFd>> open_file_handles;
    std::unordered_map<void*, std::unique_ptr<DirIterator>> open_dir_handles;
    const id_mappings gid_mappings;
    const id_mappings uid_mappings;
    const std::string sshfs_exec_line;
    std::atomic<bool> stop_invoked{false};
};
} // namespace multipass
