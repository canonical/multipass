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

#include "sftp_server.h"

#include <multipass/cli/client_platform.h>
#include <multipass/exceptions/exitless_sshprocess_exceptions.h>
#include <multipass/exceptions/ssh_exception.h>
#include <multipass/logging/log.h>
#include <multipass/platform.h>
#include <multipass/ssh/libssh_wrapper.h>
#include <multipass/ssh/plain_sftp_message.h>
#include <multipass/ssh/plain_ssh_process.h>
#include <multipass/ssh/ssh_session.h>
#include <multipass/sshfs_mount/sftp_message.h>
#include <multipass/sshfs_mount/sftp_protocol.h>
#include <multipass/utils.h>

#include <QDir>
#include <QFile>

#include <fcntl.h>

#include <optional>
#include <type_traits>

namespace mp = multipass;
namespace mpl = multipass::logging;
namespace fs = std::filesystem;

namespace
{
constexpr auto category = "sftp server";
using namespace std::literals::chrono_literals;

// How long the server waits for client activity before probing the peer with a keepalive. This is
// independent of the SSH session timeout, which bounds every blocking libssh call (see the
// PlainSSHSession constructor).
constexpr auto keepalive_interval = 30s;
constexpr int keepalive_interval_ms =
    std::chrono::duration_cast<std::chrono::milliseconds>(keepalive_interval).count();
constexpr uint32_t id_unchanged = 0xFFFFFFFF; // (uint32_t)-1, sent by sshfs for an id to keep

enum Permissions
{
    read_user = 0400,
    write_user = 0200,
    exec_user = 0100,
    read_group = 040,
    write_group = 020,
    exec_group = 010,
    read_other = 04,
    write_other = 02,
    exec_other = 01
};

// TODO@sftp dump
auto make_sftp_session(ssh_session session, ssh_channel channel)
{
    mp::SftpServer::SftpSessionUptr sftp_server_session{
        MP_LIBSSH.sftp_server_new(session, channel),
        [](sftp_session s) { MP_LIBSSH.sftp_server_free(s); }};
    // The function sftp_server_init was expanded here to avoid deprecation warnings.
    // TODO: move to callback-based sftp implementations.
    // https://github.com/canonical/multipass/issues/4445

    /* handles setting the sftp->client_version */
    sftp_client_message msg{MP_LIBSSH.sftp_get_client_message(sftp_server_session.get())};
    if (msg == nullptr)
    {
        throw mp::SSHException("[sftp] server init failed: 'Null client message'");
    }

    if (msg->type != SSH_FXP_INIT)
    {
        throw mp::SSHException(fmt::format(
            "[sftp] server init failed: 'FATAL: Packet read of type {} instead of SSH_FXP_INIT'",
            msg->type));
    }

    // Optional: Log the SSH_FXP_INIT reception like libssh does with SSH_LOG but with mp::log

    if (MP_LIBSSH.sftp_reply_version(msg) != SSH_OK)
    {
        throw mp::SSHException(
            "[sftp] server init failed: 'FATAL: Failed to process the SSH_FXP_INIT message'");
    }

    return sftp_server_session;
}

[[nodiscard]] int reply_ok(sftp_client_message msg)
{
    return MP_LIBSSH.sftp_reply_status(msg, SSH_FX_OK, nullptr);
}

[[nodiscard]] bool reply_ok(mp::SftpMessage& msg)
{
    return msg.reply_status(mp::SftpStatus::ok);
}

[[nodiscard]] int reply_failure(sftp_client_message msg)
{
    return MP_LIBSSH.sftp_reply_status(msg, SSH_FX_FAILURE, nullptr);
}

[[nodiscard]] bool reply_failure(mp::SftpMessage& msg)
{
    return msg.reply_status(mp::SftpStatus::failure);
}

[[nodiscard]] int reply_perm_denied(sftp_client_message msg)
{
    return MP_LIBSSH.sftp_reply_status(msg, SSH_FX_PERMISSION_DENIED, "permission denied");
}

[[nodiscard]] bool reply_perm_denied(mp::SftpMessage& msg)
{
    return msg.reply_status(mp::SftpStatus::permission_denied, "permission denied");
}

[[nodiscard]] int reply_bad_handle(sftp_client_message msg, const char* type)
{
    return MP_LIBSSH.sftp_reply_status(msg,
                                       SSH_FX_BAD_MESSAGE,
                                       fmt::format("{}: invalid handle", type).c_str());
}

[[nodiscard]] bool reply_bad_handle(mp::SftpMessage& msg, std::string_view type)
{
    return msg.reply_status(mp::SftpStatus::bad_message, fmt::format("{}: invalid handle", type));
}

[[nodiscard]] bool reply_unsupported(mp::SftpMessage& msg)
{
    return msg.reply_status(mp::SftpStatus::op_unsupported, "Unsupported message");
}

// TODO@sftp drop once platform::symlink_attr_from produces SftpAttributes
std::optional<mp::SftpAttributes> symlink_attr_from(const fs::path& path)
{
    sftp_attributes_struct raw{};
    if (mp::platform::symlink_attr_from(path.string().c_str(), &raw) != 0)
        return std::nullopt;

    return mp::SftpAttributes{raw.flags,
                              raw.size,
                              raw.uid,
                              raw.gid,
                              raw.permissions,
                              raw.atime,
                              raw.mtime};
}

fmt::memory_buffer& operator<<(fmt::memory_buffer& buf, const char* v)
{
    fmt::format_to(std::back_inserter(buf), "{}", v);
    return buf;
}

std::string longname_from(const QFileInfo& file_info, const std::string& filename)
{
    fmt::memory_buffer out;
    auto mode = file_info.permissions();

    if (file_info.isSymLink())
        out << "l";
    else if (file_info.isDir())
        out << "d";
    else
        out << "-";

    /* user */
    if (mode & QFileDevice::ReadOwner)
        out << "r";
    else
        out << "-";

    if (mode & QFileDevice::WriteOwner)
        out << "w";
    else
        out << "-";

    if (mode & QFileDevice::ExeOwner)
        out << "x";
    else
        out << "-";

    /*group*/
    if (mode & QFileDevice::ReadGroup)
        out << "r";
    else
        out << "-";

    if (mode & QFileDevice::WriteGroup)
        out << "w";
    else
        out << "-";

    if (mode & QFileDevice::ExeGroup)
        out << "x";
    else
        out << "-";

    /* other */
    if (mode & QFileDevice::ReadOther)
        out << "r";
    else
        out << "-";

    if (mode & QFileDevice::WriteOther)
        out << "w";
    else
        out << "-";

    if (mode & QFileDevice::ExeOther)
        out << "x";
    else
        out << "-";

    fmt::format_to(std::back_inserter(out),
                   " 1 {} {} {}",
                   file_info.ownerId(),
                   file_info.groupId(),
                   file_info.size());

    const auto timestamp = file_info.lastModified().toString("MMM d hh:mm:ss yyyy").toStdString();
    fmt::format_to(std::back_inserter(out), " {} {}", timestamp, filename);

    return fmt::to_string(out);
}

auto to_unix_permissions(QFile::Permissions perms)
{
    int out = 0;

    if (perms & QFileDevice::ReadOwner)
        out |= Permissions::read_user;
    if (perms & QFileDevice::WriteOwner)
        out |= Permissions::write_user;
    if (perms & QFileDevice::ExeOwner)
        out |= Permissions::exec_user;
    if (perms & QFileDevice::ReadGroup)
        out |= Permissions::read_group;
    if (perms & QFileDevice::WriteGroup)
        out |= Permissions::write_group;
    if (perms & QFileDevice::ExeGroup)
        out |= Permissions::exec_group;
    if (perms & QFileDevice::ReadOther)
        out |= Permissions::read_other;
    if (perms & QFileDevice::WriteOther)
        out |= Permissions::write_other;
    if (perms & QFileDevice::ExeOther)
        out |= Permissions::exec_other;

    return out;
}

// TODO@sftp dump
void check_sshfs_status(mp::SSHProcess& sshfs_process)
{
    if (sshfs_process.exit_recognized(250ms))
    {
        // This `if` is artificial and should not really be here. However there is a complex
        // arrangement of Sftp and SshfsMount tests depending on this.
        if (sshfs_process.exit_code(250ms) != 0) // TODO remove
            throw std::runtime_error(sshfs_process.read_std_error());
    }
}

// TODO@sftp dump
auto create_sshfs_process(mp::SSHSession& session,
                          const std::string& sshfs_exec_line,
                          const std::string& source,
                          const std::string& target)
{
    auto sshfs_process = session.exec(
        fmt::format("sudo -n {} :{:?} {:?}", sshfs_exec_line, source, target));

    check_sshfs_status(*sshfs_process);

    return sshfs_process;
}

std::optional<uint32_t> mapped_id_for(const mp::id_mappings& id_maps, const int id)
{
    auto found = std::find_if(id_maps.cbegin(), id_maps.cend(), [id](std::pair<int, int> p) {
        return id == p.first;
    });

    return found == id_maps.cend() ? std::nullopt : std::optional<uint32_t>(found->second);
}

std::optional<uint32_t> reverse_id_for(const mp::id_mappings& id_maps, const int id)
{
    auto found = std::find_if(id_maps.cbegin(), id_maps.cend(), [id](std::pair<int, int> p) {
        return id == p.second;
    });
    return found == id_maps.cend() ? std::nullopt : std::optional<uint32_t>(found->first);
}

constexpr bool follows_symlinks(mp::SftpMessageType type)
{
    switch (type)
    {
    case mp::SftpMessageType::open:
    case mp::SftpMessageType::opendir:
    case mp::SftpMessageType::realpath:
    case mp::SftpMessageType::setstat:
    case mp::SftpMessageType::stat:
        return true;
    case mp::SftpMessageType::lstat:
    case mp::SftpMessageType::readlink:
    case mp::SftpMessageType::remove:
    case mp::SftpMessageType::rmdir:
    case mp::SftpMessageType::mkdir:
    case mp::SftpMessageType::rename:
    case mp::SftpMessageType::symlink:
        return false;
    default:
        return false; // Fail-safe default
    }
}

// TODO@sftp dump once handlers take SftpMessage
mp::SftpMessageType type_of(sftp_client_message msg)
{
    return static_cast<mp::SftpMessageType>(MP_LIBSSH.sftp_client_message_get_type(msg));
}
} // namespace

mp::SftpServer::SftpServer(std::unique_ptr<SSHSession>&& session,
                           const std::string& source,
                           const std::string& target,
                           id_mappings&& gid_mappings,
                           id_mappings&& uid_mappings,
                           const std::string& sshfs_exec_line)
    : ssh_session_obj{std::move(session)}, // TODO@sftp dump field
      sshfs_process{create_sshfs_process(*ssh_session_obj, sshfs_exec_line, source, target)},
      raw_sftp_session{make_sftp_session(*ssh_session_obj,
                                         static_cast<PlainSSHProcess*>(sshfs_process.get())
                                             ->release_channel())}, // TODO@rewiressh no cast
      source_path{MP_FILEOPS.weakly_canonical(source)},
      target_path{fs::path(target).lexically_normal()},
      gid_mappings{std::move(gid_mappings)},
      uid_mappings{std::move(uid_mappings)},
      sshfs_exec_line{sshfs_exec_line}
{
}

mp::SftpServer::~SftpServer()
{
    stop_invoked = true;
}

mp::SftpAttributes mp::SftpServer::attr_from(const QFileInfo& file_info)
{
    SftpAttributes attr{};

    attr.size = file_info.size();

    attr.uid = mapped_uid_for(file_info.ownerId()).value_or(id_unchanged);
    attr.gid = mapped_gid_for(file_info.groupId()).value_or(id_unchanged);

    attr.permissions = to_unix_permissions(file_info.permissions());
    attr.atime = file_info.lastRead().toUTC().toMSecsSinceEpoch() / 1000;
    attr.mtime = file_info.lastModified().toUTC().toMSecsSinceEpoch() / 1000;
    attr.flags = SftpAttrFlags::size | SftpAttrFlags::uidgid | SftpAttrFlags::permissions |
                 SftpAttrFlags::acmodtime;

    if (file_info.isSymLink())
        attr.permissions |= SftpFileMode::symlink | 0777;
    else if (file_info.isDir())
        attr.permissions |= SftpFileMode::directory;
    else if (file_info.isFile())
        attr.permissions |= SftpFileMode::regular;

    return attr;
}

inline std::optional<uint32_t> mp::SftpServer::mapped_uid_for(const int uid)
{
    return mapped_id_for(uid_mappings, uid);
}

inline std::optional<uint32_t> mp::SftpServer::mapped_gid_for(const int gid)
{
    return mapped_id_for(gid_mappings, gid);
}

inline std::optional<uint32_t> mp::SftpServer::reverse_uid_for(const int uid)
{
    return reverse_id_for(uid_mappings, uid);
}

inline std::optional<uint32_t> mp::SftpServer::reverse_gid_for(const int gid)
{
    return reverse_id_for(gid_mappings, gid);
}

inline bool mp::SftpServer::has_uid_mapping_for(const int uid)
{
    return std::any_of(uid_mappings.begin(), uid_mappings.end(), [uid](std::pair<int, int> p) {
        return uid == p.first;
    });
}

inline bool mp::SftpServer::has_gid_mapping_for(const int gid)
{
    return std::any_of(gid_mappings.begin(), gid_mappings.end(), [gid](std::pair<int, int> p) {
        return gid == p.first;
    });
}

inline bool mp::SftpServer::has_reverse_uid_mapping_for(const int uid)
{
    return std::any_of(uid_mappings.cbegin(), uid_mappings.cend(), [uid](std::pair<int, int> p) {
        return uid == p.second;
    });
}

inline bool mp::SftpServer::has_reverse_gid_mapping_for(const int gid)
{
    return std::any_of(gid_mappings.cbegin(), gid_mappings.cend(), [gid](std::pair<int, int> p) {
        return gid == p.second;
    });
}

bool mp::SftpServer::has_id_mappings_for(const QFileInfo& file_info)
{
    return has_uid_mapping_for(MP_FILEOPS.ownerId(file_info)) &&
           has_gid_mapping_for(MP_FILEOPS.groupId(file_info));
}

bool mp::SftpServer::validate_path(const fs::path& current_path, bool follows_symlink) const
{
    if (source_path.empty() || current_path.empty())
        return false;

    // System calls would see the path only up to the NUL, but we would validate all of it
    if (current_path.native().find(fs::path::value_type{}) != fs::path::string_type::npos)
    {
        mpl::trace(category, "Path contains a NUL character: {:?}", current_path.string());
        return false;
    }

    fs::path final_path;
    try
    {

        // weakly_canonical allows paths that do not exist. This means that broken links will be
        // treated as literal folders/files, so they need to be filtered out.
        fs::path check_path = follows_symlink ? current_path : current_path.parent_path();
        if (check_path.empty())
        {
            check_path = ".";
        }
        while (check_path != check_path.parent_path() && !MP_FILEOPS.exists(check_path))
        {
            if (MP_FILEOPS.is_symlink(check_path))
            {
                // A broken symlink was detected! It could point anywhere on the host.
                return false;
            }
            check_path = check_path.parent_path();
        }
        // If no broken symlinks, canonicalize the path.
        if (follows_symlink)
            final_path = MP_FILEOPS.weakly_canonical(current_path);
        else
        {
            // The target path is a symlink, we examine the parent path
            auto resolved_parent = MP_FILEOPS.weakly_canonical(current_path.parent_path());
            // If no broken symlinks, canonicalize the path.
            final_path = (resolved_parent / current_path.filename()).lexically_normal();
        }
    }
    catch (const fs::filesystem_error& e)
    {
        mpl::trace(category, "Could not resolve path {:?}: {}", current_path.string(), e.what());
        return false;
    }

    auto [source_it, current_it] = std::mismatch(source_path.begin(),
                                                 source_path.end(),
                                                 final_path.begin(),
                                                 final_path.end());
    return source_it == source_path.end();
}

fs::path mp::SftpServer::get_absolute_path(std::string_view path) const
{
    fs::path client_path{path};
    return client_path.is_relative() && !client_path.empty() ? source_path / client_path
                                                             : client_path;
}

fs::path mp::SftpServer::get_absolute_path(const char* path) const
{
    return get_absolute_path(path != nullptr ? std::string_view{path} : std::string_view{});
}

std::optional<fs::path> mp::SftpServer::get_validated_path(sftp_client_message msg) const
{
    return get_validated_path(get_absolute_path(MP_LIBSSH.sftp_client_message_get_filename(msg)),
                              follows_symlinks(type_of(msg)));
}

std::optional<fs::path> mp::SftpServer::get_validated_path(const SftpMessage& msg) const
{
    return get_validated_path(get_absolute_path(msg.filename().value_or(std::string_view{})),
                              follows_symlinks(msg.type()));
}

std::optional<fs::path> mp::SftpServer::get_validated_path(fs::path path, bool follows) const
{
    if (!validate_path(path, follows))
    {
        mpl::trace(category,
                   "{}: cannot validate path {:?} against source {:?}",
                   __FUNCTION__,
                   path.string(),
                   source_path.string());
        return std::nullopt;
    }
    return path;
}

std::string mp::SftpServer::host_to_guest_path(const fs::path& host_path) const
{
    std::error_code ec;
    // Get the relative difference between the host path and the mount root
    auto relative = MP_FILEOPS.relative(host_path, source_path, ec);

    if (ec || relative.empty() || relative == "." || relative.begin()->string() == ".." ||
        relative.is_absolute() || relative.has_root_name())
    {
        // If the path is outside the mount or invalid, return the mount path
        return target_path.generic_string();
    }

    // Return it as an absolute path from the perspective of the guest
    return (target_path / relative).lexically_normal().generic_string();
}

void mp::SftpServer::process_message(SftpMessage& msg, sftp_client_message raw_msg)
{
    // TODO@sftp pass msg to handlers, returning bool, and drop raw_msg
    bool replied = false;
    const auto type = msg.type();
    switch (type)
    {
    case SftpMessageType::realpath:
        replied = handle_realpath(msg);
        break;
    case SftpMessageType::opendir:
        replied = handle_opendir(msg);
        break;
    case SftpMessageType::mkdir:
        replied = handle_mkdir(msg);
        break;
    case SftpMessageType::rmdir:
        replied = handle_rmdir(msg);
        break;
    case SftpMessageType::lstat:
    case SftpMessageType::stat:
        replied = handle_stat(msg, type == SftpMessageType::stat);
        break;
    case SftpMessageType::fstat:
        replied = handle_fstat(msg);
        break;
    case SftpMessageType::readdir:
        replied = handle_readdir(msg);
        break;
    case SftpMessageType::close:
        replied = handle_close(msg);
        break;
    case SftpMessageType::open:
        replied = handle_open(msg);
        break;
    case SftpMessageType::read:
        replied = handle_read(msg);
        break;
    case SftpMessageType::write:
        replied = handle_write(msg);
        break;
    case SftpMessageType::rename:
        replied = handle_rename(msg);
        break;
    case SftpMessageType::remove:
        replied = handle_remove(msg);
        break;
    case SftpMessageType::setstat:
    case SftpMessageType::fsetstat:
        replied = handle_setstat(raw_msg) == SSH_OK;
        break;
    case SftpMessageType::readlink:
        replied = handle_readlink(msg);
        break;
    case SftpMessageType::symlink:
        replied = handle_symlink(msg);
        break;
    case SftpMessageType::extended:
        replied = handle_extended(msg);
        break;
    default:
        mpl::trace(category, "Unknown message: {}", static_cast<int>(type));
        replied = reply_unsupported(msg);
    }
    if (!replied)
        mpl::error(category, "error occurred when replying to client");
}

void mp::SftpServer::run()
{
    while (true)
    {
        // Wait for data before reading: sftp_get_client_message blocks, bounded by the session
        // timeout, which is far shorter than the idle periods of a quiet mount.
        const int poll_result = MP_LIBSSH.ssh_channel_poll_timeout(raw_sftp_session->channel,
                                                                   keepalive_interval_ms,
                                                                   /* is_stderr = */ 0);
        if (poll_result == 0) // idle: nothing arrived within the interval
        {
            if (stop_invoked)
                break;

            mpl::trace(category,
                       "no client activity for {}s, sending keepalive",
                       keepalive_interval.count());
            // Waits for the peer's reply, bounded by the session timeout. A dead peer surfaces as
            // an error on the next poll.
            MP_LIBSSH.ssh_send_keepalive(*ssh_session_obj);
            continue;
        }

        // poll_result > 0: bytes available; < 0 (SSH_ERROR/SSH_EOF): peer gone or session broken,
        // handled below exactly like a null message.
        const auto raw_msg = poll_result > 0
                               ? MP_LIBSSH.sftp_get_client_message(raw_sftp_session.get())
                               : nullptr;
        if (raw_msg == nullptr)
        {
            if (stop_invoked)
                break;

            int status{0};
            try
            {
                status = sshfs_process->exit_code(250ms);
            }
            catch (const mp::ExitlessSSHProcessException&) // should we limit this to
                                                           // SSHProcessExitError?
            {
                status = 1;
            }

            if (status != 0)
            {
                mpl::error(category,
                           "sshfs in the instance appears to have exited unexpectedly.  Trying to "
                           "recover.");

                std::string mount_path = [this] {
                    auto proc = ssh_session_obj->exec(
                        fmt::format("findmnt --source :{}  -o TARGET -n", source_path));
                    return proc->read_std_output();
                }();

                if (!mount_path.empty())
                {
                    // TODO@sftp nodiscard
                    (void)ssh_session_obj->exec(fmt::format("sudo umount {}", mount_path));
                }

                sshfs_process = create_sshfs_process(*ssh_session_obj,
                                                     sshfs_exec_line,
                                                     source_path.string(),
                                                     target_path.generic_string());
                raw_sftp_session = make_sftp_session(
                    *ssh_session_obj,
                    static_cast<PlainSSHProcess*>(sshfs_process.get())
                        ->release_channel()); // TODO@rewiressh no cast

                continue;
            }
            else
            {
                break;
            }
        }

        PlainSftpMessage msg{*raw_msg}; // owns raw_msg
        process_message(msg, raw_msg);
    }
}

void mp::SftpServer::stop()
{
    stop_invoked = true;
    ssh_session_obj->shutdown_custom_socket(); // TODO@sftp there should be a better way...
}

bool mp::SftpServer::handle_close(SftpMessage& msg)
{
    const auto id = msg.handle();
    if (!open_file_handles.erase(id) && !open_dir_handles.erase(id))
    {
        mpl::trace(category, "{}: bad handle requested", __FUNCTION__);
        return reply_bad_handle(msg, "close");
    }

    msg.remove_handle();
    return reply_ok(msg);
}

bool mp::SftpServer::handle_fstat(SftpMessage& msg)
{
    const auto handle = get_handle<NamedFd>(msg);
    if (handle == nullptr)
    {
        mpl::trace(category, "{}: bad handle requested", __FUNCTION__);
        return reply_bad_handle(msg, "fstat");
    }

    const auto& [path, _] = *handle;

    if (!validate_path(path, follows_symlinks(msg.type())))
    {
        mpl::trace(category,
                   "{}: cannot validate target path {:?} against source {:?}",
                   __FUNCTION__,
                   path.string(),
                   source_path.string());
        return reply_perm_denied(msg);
    }

    QFileInfo file_info(path);

    if (file_info.isSymLink())
        file_info = QFileInfo(file_info.symLinkTarget());

    return msg.reply_attributes(attr_from(file_info));
}

bool mp::SftpServer::handle_mkdir(SftpMessage& msg)
{
    const auto filename = get_validated_path(msg);
    if (!filename.has_value())
        return reply_perm_denied(msg);

    const auto attributes = msg.attributes();
    if (!attributes)
    {
        mpl::trace(category, "{}: no attributes for {:?}", __FUNCTION__, filename->string());
        return reply_failure(msg);
    }

    QDir dir(*filename);
    QFileInfo current_dir(*filename);
    QFileInfo parent_dir(current_dir.path());

    if (!has_id_mappings_for(parent_dir))
    {
        mpl::trace(category,
                   "{}: cannot create path {:?} with permissions \'{}:{}\': permission denied",
                   __FUNCTION__,
                   filename->string(),
                   parent_dir.ownerId(),
                   parent_dir.groupId());
        return reply_perm_denied(msg);
    }

    if (!dir.mkdir(QString::fromStdString(filename->string())))
    {
        mpl::trace(category, "{}: mkdir failed for {:?}", __FUNCTION__, filename->string());
        return reply_failure(msg);
    }

    if (attributes->flags & SftpAttrFlags::permissions &&
        !MP_PLATFORM.set_permissions(*filename, static_cast<fs::perms>(attributes->permissions)))
    {
        mpl::trace(category,
                   "{}: set permissions failed for {:?}",
                   __FUNCTION__,
                   filename->string());
        return reply_failure(msg);
    }

    auto rev_uid = reverse_uid_for(parent_dir.ownerId()).value_or(parent_dir.ownerId());
    auto rev_gid = reverse_gid_for(parent_dir.groupId()).value_or(parent_dir.groupId());

    if (MP_PLATFORM.chown(filename->string().c_str(), rev_uid, rev_gid) < 0)
    {
        mpl::trace(category,
                   "failed to chown {:?} to owner:{} and group:{}",
                   filename->string(),
                   rev_uid,
                   rev_gid);
        return reply_failure(msg);
    }

    return reply_ok(msg);
}

bool mp::SftpServer::handle_rmdir(SftpMessage& msg)
{
    const auto filename = get_validated_path(msg);
    if (!filename.has_value())
        return reply_perm_denied(msg);

    QFileInfo current_dir(*filename);
    if (MP_FILEOPS.exists(current_dir) && !has_id_mappings_for(current_dir))
    {
        mpl::trace(category,
                   "{}: cannot access path {:?} without id mapping: permission denied",
                   __FUNCTION__,
                   filename->string());
        return reply_perm_denied(msg);
    }

    std::error_code err;
    if (!MP_FILEOPS.remove(*filename, err) && !err)
        err = std::make_error_code(std::errc::no_such_file_or_directory);

    if (err)
    {
        mpl::trace(category,
                   "{}: rmdir failed for {:?}: {}",
                   __FUNCTION__,
                   filename->string(),
                   err.message());
        return reply_failure(msg);
    }

    return reply_ok(msg);
}

bool mp::SftpServer::handle_open(SftpMessage& msg)
{
    const auto filename = get_validated_path(msg);
    if (!filename.has_value())
        return reply_perm_denied(msg);

    const auto attributes = msg.attributes();
    if (!attributes)
    {
        mpl::trace(category, "{}: no attributes for {:?}", __FUNCTION__, filename->string());
        return reply_failure(msg);
    }

    std::error_code err;
    const auto status = MP_FILEOPS.symlink_status(*filename, err);
    if (err && status.type() != fs::file_type::not_found)
    {
        mpl::trace(category, "Cannot get status of {:?}: {}", filename->string(), err.message());
        return reply_perm_denied(msg);
    }
    const auto exists = fs::is_symlink(status) || fs::is_regular_file(status);

    QFileInfo file_info(*filename);
    QFileInfo current_dir(file_info.path());
    if ((exists && !has_id_mappings_for(file_info)) ||
        (!exists && !has_id_mappings_for(current_dir)))
    {
        mpl::trace(category,
                   "{}: cannot access path {:?} without id mapping: permission denied",
                   __FUNCTION__,
                   filename->string());
        return reply_perm_denied(msg);
    }

    int mode = 0;
    const auto flags = msg.open_flags();

    if ((flags & SftpOpenFlags::read) && (flags & SftpOpenFlags::write))
        mode |= O_RDWR;
    else if (flags & SftpOpenFlags::read)
        mode |= O_RDONLY;
    else if (flags & SftpOpenFlags::write)
        mode |= O_WRONLY;

    if (flags & SftpOpenFlags::append)
        mode |= O_APPEND;

    if (flags & SftpOpenFlags::trunc)
        mode |= O_TRUNC;

    if (flags & SftpOpenFlags::creat)
        mode |= O_CREAT;

    if (flags & SftpOpenFlags::excl)
        mode |= O_EXCL;

    constexpr uint32_t default_permissions = 0666; // same as OpenSSH
    const auto permissions = attributes->flags & SftpAttrFlags::permissions
                                 ? attributes->permissions
                                 : default_permissions;
    auto named_fd = MP_FILEOPS.open_fd(*filename, mode, permissions);
    if (named_fd->fd == -1)
    {
        mpl::trace(category, "Cannot open {:?}: {}", filename->string(), std::strerror(errno));
        return reply_failure(msg);
    }

    if (!exists)
    {
        auto new_uid = reverse_uid_for(current_dir.ownerId()).value_or(current_dir.ownerId());
        auto new_gid = reverse_gid_for(current_dir.groupId()).value_or(current_dir.groupId());

        if (MP_PLATFORM.chown(filename->string().c_str(), new_uid, new_gid) < 0)
        {
            mpl::trace(category,
                       "failed to chown {:?} to owner:{} and group:{}",
                       filename->string(),
                       new_uid,
                       new_gid);
            return reply_failure(msg);
        }
    }

    return reply_handle(msg, std::move(named_fd), "open");
}

bool mp::SftpServer::handle_opendir(SftpMessage& msg)
{
    const auto filename = get_validated_path(msg);
    if (!filename.has_value())
        return reply_perm_denied(msg);

    std::error_code err;
    auto dir_iterator = MP_FILEOPS.dir_iterator(*filename, err);

    if (err.value() == int(std::errc::no_such_file_or_directory) ||
        err.value() == int(std::errc::no_such_process))
    {
        mpl::trace(category, "Cannot open directory {:?}: {}", filename->string(), err.message());
        return msg.reply_status(SftpStatus::no_such_file, "no such directory");
    }

    if (err.value() == int(std::errc::permission_denied))
    {
        mpl::trace(category, "Cannot read directory {:?}: {}", filename->string(), err.message());
        return reply_perm_denied(msg);
    }

    QFileInfo file_info{*filename};
    if (!has_id_mappings_for(file_info))
    {
        mpl::trace(category,
                   "{}: cannot access path {:?} without id mapping: permission denied",
                   __FUNCTION__,
                   filename->string());
        return reply_perm_denied(msg);
    }

    return reply_handle(msg, std::move(dir_iterator), "opendir");
}

bool mp::SftpServer::handle_read(SftpMessage& msg)
{
    const auto handle = get_handle<NamedFd>(msg);
    if (handle == nullptr)
    {
        mpl::trace(category, "{}: bad handle requested", __FUNCTION__);
        return reply_bad_handle(msg, "read");
    }

    const auto& [path, file] = *handle;

    if (MP_FILEOPS.lseek(file, msg.offset(), SEEK_SET) == -1)
    {
        mpl::trace(category,
                   "{}: cannot seek to position {} in {:?}",
                   __FUNCTION__,
                   msg.offset(),
                   path.string());
        return reply_failure(msg);
    }

    constexpr auto max_packet_size = 65536u;
    std::array<char, max_packet_size> buffer{};

    const auto len = std::min(msg.length(), max_packet_size);
    if (const auto r = MP_FILEOPS.read(file, buffer.data(), len); r > 0)
        return msg.reply_data(buffer.data(), r);
    else if (r == 0)
        return msg.reply_status(SftpStatus::eof, "End of file");

    const auto read_errno = errno; // before logging can clobber it
    mpl::trace(category,
               "{}: read failed for {:?}: {}",
               __FUNCTION__,
               path.string(),
               std::strerror(read_errno));
    return msg.reply_status(SftpStatus::failure, std::strerror(read_errno));
}

bool mp::SftpServer::handle_readdir(SftpMessage& msg)
{
    const auto handle = get_handle<DirIterator>(msg);
    if (handle == nullptr)
    {
        mpl::trace(category, "{}: bad handle requested", __FUNCTION__);
        return reply_bad_handle(msg, "readdir");
    }

    auto& dir_iterator = *handle;

    constexpr auto max_num_entries_per_packet = 50;
    auto num_entries = 0;
    while (num_entries < max_num_entries_per_packet && dir_iterator.hasNext())
    {
        const auto& entry = dir_iterator.next();
        QFileInfo file_info(entry.path());
        SftpAttributes attr{};
        if (entry.is_symlink())
        {
            const auto symlink_attr = symlink_attr_from(file_info.absoluteFilePath().toStdString());
            if (!symlink_attr) // e.g. removed since listed
            {
                const auto& path = entry.path().string();
                mpl::trace(category, "{}: skipping unreadable symlink {:?}", __FUNCTION__, path);

                continue;
            }

            attr = *symlink_attr;
            attr.uid = mapped_uid_for(attr.uid).value_or(id_unchanged);
            attr.gid = mapped_gid_for(attr.gid).value_or(id_unchanged);
        }
        else
        {
            attr = attr_from(file_info);
        }
        const auto name = entry.path().filename().string();
        if (!msg.reply_names_add(name, longname_from(file_info, name), attr))
        {
            mpl::trace(category, "{}: cannot add entry {:?}", __FUNCTION__, name);
            return reply_failure(msg);
        }
        ++num_entries;
    }

    if (num_entries == 0)
        return msg.reply_status(SftpStatus::eof);

    return msg.reply_names();
}

bool mp::SftpServer::handle_readlink(SftpMessage& msg)
{
    const auto filename = get_validated_path(msg);
    if (!filename.has_value())
        return reply_perm_denied(msg);

    std::error_code ec;
    // We give the raw stored link when reading, block on openat
    auto raw_link = MP_FILEOPS.read_symlink(*filename, ec);
    if (ec)
    {
        mpl::trace(category, "{}: invalid link for {:?}", __FUNCTION__, filename->string());
        return msg.reply_status(SftpStatus::no_such_file, "invalid link");
    }

    QFileInfo file_info{*filename};
    if (!has_id_mappings_for(file_info))
    {
        mpl::trace(category,
                   "{}: cannot access path {:?} without id mapping: permission denied",
                   __FUNCTION__,
                   filename->string());
        return reply_perm_denied(msg);
    }

    const auto link = raw_link.string();
    if (!msg.reply_names_add(link, link, {}))
    {
        mpl::trace(category, "{}: cannot add entry {:?}", __FUNCTION__, link);
        return reply_failure(msg);
    }

    return msg.reply_names();
}

bool mp::SftpServer::handle_realpath(SftpMessage& msg)
{
    const auto filename = get_validated_path(msg);
    if (!filename.has_value())
        return reply_perm_denied(msg);

    QFileInfo file_info{*filename};
    if (!has_id_mappings_for(file_info))
    {
        mpl::trace(category,
                   "{}: cannot access path {:?} without id mapping: permission denied",
                   __FUNCTION__,
                   filename->string());
        return reply_perm_denied(msg);
    }

    // Path is already absolute from get_validated_path
    return msg.reply_name(host_to_guest_path(*filename));
}

bool mp::SftpServer::handle_remove(SftpMessage& msg)
{
    const auto filename = get_validated_path(msg);
    if (!filename.has_value())
        return reply_perm_denied(msg);

    QFileInfo file_info{*filename};
    if (MP_FILEOPS.exists(file_info) && !has_id_mappings_for(file_info))
    {
        mpl::trace(category,
                   "{}: cannot access path {:?} without id mapping: permission denied",
                   __FUNCTION__,
                   filename->string());
        return reply_perm_denied(msg);
    }

    std::error_code err;
    if (!MP_FILEOPS.remove(*filename, err) && !err)
        err = std::make_error_code(std::errc::no_such_file_or_directory);

    if (err)
    {
        mpl::trace(category,
                   "{}: cannot remove {:?}: {}",
                   __FUNCTION__,
                   filename->string(),
                   err.message());
        return reply_failure(msg);
    }

    return reply_ok(msg);
}

bool mp::SftpServer::handle_rename(SftpMessage& msg)
{
    const auto source = get_validated_path(msg);
    if (!source.has_value())
        return reply_perm_denied(msg);

    QFileInfo source_info{*source};
    if (!source_info.isSymLink() && !MP_FILEOPS.exists(source_info))
    {
        mpl::trace(category,
                   "{}: cannot rename {:?}: no such file",
                   __FUNCTION__,
                   source->string());
        return msg.reply_status(SftpStatus::no_such_file, "no such file");
    }

    if (!has_id_mappings_for(source_info))
    {
        mpl::trace(category,
                   "{}: cannot access path {:?} without id mapping: permission denied",
                   __FUNCTION__,
                   source->string());
        return reply_perm_denied(msg);
    }

    const auto data = msg.data();
    if (!data)
    {
        mpl::trace(category, "{}: no target path for {:?}", __FUNCTION__, source->string());
        return reply_failure(msg);
    }

    const auto target = get_absolute_path(*data);
    // Hardcode false: Renaming overwrites a target link, it does not follow it!
    if (!validate_path(target, false))
    {
        mpl::trace(category,
                   "{}: cannot validate target path {:?} against source {:?}",
                   __FUNCTION__,
                   target.string(),
                   source_path.string());
        return reply_perm_denied(msg);
    }

    QFileInfo target_info{target};
    if (MP_FILEOPS.exists(target_info) && !has_id_mappings_for(target_info))
    {
        mpl::trace(category,
                   "{}: cannot access path {:?} without id mapping: permission denied",
                   __FUNCTION__,
                   target.string());
        return reply_perm_denied(msg);
    }

    QFile target_file{target};
    if (MP_FILEOPS.exists(target_info))
    {
        if (!MP_FILEOPS.remove(target_file))
        {
            mpl::trace(category,
                       "{}: cannot remove {:?} for renaming",
                       __FUNCTION__,
                       target.string());
            return reply_failure(msg);
        }
    }

    QFile source_file{*source};
    if (!MP_FILEOPS.rename(source_file, target.string().c_str()))
    {
        mpl::trace(category,
                   "{}: failed renaming {:?} to {:?}",
                   __FUNCTION__,
                   source->string(),
                   target.string());
        return reply_failure(msg);
    }

    return reply_ok(msg);
}

int mp::SftpServer::handle_setstat(sftp_client_message msg)
{
    fs::path filename;

    if (type_of(msg) == SftpMessageType::fsetstat)
    {
        const auto handle = get_handle<NamedFd>(msg);
        if (handle == nullptr)
        {
            mpl::trace(category, "{}: bad handle requested", __FUNCTION__);
            return reply_bad_handle(msg, "setstat");
        }

        const auto& [path, _] = *handle;
        filename = path;
    }
    else
    {
        const auto validated_filename = get_validated_path(msg);
        if (!validated_filename.has_value())
            return reply_perm_denied(msg);

        filename = *validated_filename;

        QFileInfo file_info{filename};
        if (!file_info.isSymLink() && !MP_FILEOPS.exists(file_info))
        {
            mpl::trace(category,
                       "{}: cannot setstat {:?}: no such file",
                       __FUNCTION__,
                       filename.string());
            return MP_LIBSSH.sftp_reply_status(msg, SSH_FX_NO_SUCH_FILE, "no such file");
        }
    }

    if (msg->attr == nullptr)
    {
        mpl::trace(category, "{}: no attributes for {:?}", __FUNCTION__, filename.string());
        return reply_failure(msg);
    }

    QFileInfo file_info{filename};
    if (!has_id_mappings_for(file_info))
    {
        mpl::trace(category,
                   "{}: cannot access path {:?} without id mapping: permission denied",
                   __FUNCTION__,
                   filename.string());
        return reply_perm_denied(msg);
    }

    if (msg->attr->flags & SftpAttrFlags::size)
    {
        QFile file{filename};
        if (!MP_FILEOPS.resize(file, msg->attr->size))
        {
            mpl::trace(category, "{}: cannot resize {:?}", __FUNCTION__, filename.string());
            return reply_failure(msg);
        }
    }

    if (msg->attr->flags & SftpAttrFlags::permissions)
    {
        if (!MP_PLATFORM.set_permissions(filename, static_cast<fs::perms>(msg->attr->permissions)))
        {
            mpl::trace(category,
                       "{}: set permissions failed for {:?}",
                       __FUNCTION__,
                       filename.string());
            return reply_failure(msg);
        }
    }

    if (msg->attr->flags & SftpAttrFlags::acmodtime)
    {
        if (MP_PLATFORM.utime(filename.string().c_str(), msg->attr->atime, msg->attr->mtime) < 0)
        {
            mpl::trace(category,
                       "{}: cannot set modification date for {:?}",
                       __FUNCTION__,
                       filename.string());
            return reply_failure(msg);
        }
    }

    if (msg->attr->flags & SftpAttrFlags::uidgid)
    {
        const auto rev_mapped_uid = id_unchanged == msg->attr->uid
                                      ? std::optional<uint32_t>{id_unchanged}
                                      : reverse_uid_for(msg->attr->uid);
        const auto rev_mapped_gid = id_unchanged == msg->attr->gid
                                      ? std::optional<uint32_t>{id_unchanged}
                                      : reverse_gid_for(msg->attr->gid);
        if (!rev_mapped_uid || !rev_mapped_gid)
        {
            mpl::trace(category,
                       "{}: cannot set ownership for {:?} without id mapping",
                       __FUNCTION__,
                       filename.string());
            return reply_perm_denied(msg);
        }

        if (MP_PLATFORM.chown(filename.string().c_str(), *rev_mapped_uid, *rev_mapped_gid) < 0)
        {
            mpl::trace(category,
                       "{}: cannot set ownership for {:?}",
                       __FUNCTION__,
                       filename.string());
            return reply_failure(msg);
        }
    }

    return reply_ok(msg);
}

bool mp::SftpServer::handle_stat(SftpMessage& msg, const bool follow)
{
    const auto filename = get_validated_path(msg);
    if (!filename.has_value())
        return reply_perm_denied(msg);

    QFileInfo file_info(*filename);
    if (!file_info.isSymLink() && !MP_FILEOPS.exists(file_info))
    {
        mpl::trace(category,
                   "{}: cannot stat {:?}: no such file",
                   __FUNCTION__,
                   filename->string());
        return msg.reply_status(SftpStatus::no_such_file, "no such file");
    }

    std::optional<SftpAttributes> attr;
    if (!follow && file_info.isSymLink())
        attr = symlink_attr_from(*filename);

    if (attr)
    {
        attr->uid = mapped_uid_for(attr->uid).value_or(id_unchanged);
        attr->gid = mapped_gid_for(attr->gid).value_or(id_unchanged);
    }
    else
    {
        if (file_info.isSymLink() && follow)
            file_info = QFileInfo(file_info.symLinkTarget());

        attr = attr_from(file_info);
    }

    return msg.reply_attributes(*attr);
}

bool mp::SftpServer::handle_symlink(SftpMessage& msg)
{
    // 9pfs implementation - host only stores and retrieves symlink strings
    //  We do not check target (link can point anywhere), openat is sandboxed
    const auto target = msg.filename();
    if (!target || target->empty())
    {
        mpl::trace(category, "{}: cannot create an empty symlink", __FUNCTION__);
        return reply_perm_denied(msg);
    }
    const std::string symlink_target{*target};

    const auto data = msg.data();
    if (!data)
    {
        mpl::trace(category, "{}: no link path for {:?}", __FUNCTION__, symlink_target);
        return reply_failure(msg);
    }

    // The actual path of the link file must be validated
    const auto link_path = get_absolute_path(*data);

    // Hardcode false: We are CREATING/EDITING a link, so we must never follow it!
    if (!validate_path(link_path, false))
    {
        mpl::trace(category,
                   "{}: cannot validate path {:?} against source {:?}",
                   __FUNCTION__,
                   link_path.string(),
                   source_path.string());
        return reply_perm_denied(msg);
    }

    // Bug: we were checking against the target path, not the link path
    QFileInfo file_info{link_path};
    if (MP_FILEOPS.exists(file_info) && !has_id_mappings_for(file_info))
    {
        mpl::trace(category,
                   "{}: cannot access path {:?} without id mapping: permission denied",
                   __FUNCTION__,
                   link_path.string());
        return reply_perm_denied(msg);
    }

    if (!MP_PLATFORM.symlink(symlink_target.c_str(),
                             link_path.string().c_str(),
                             QFileInfo{QString::fromStdString(symlink_target)}.isDir()))
    {
        mpl::trace(category,
                   "{}: failure creating symlink to {:?} at {:?}",
                   __FUNCTION__,
                   symlink_target,
                   link_path.string());
        return reply_failure(msg);
    }

    return reply_ok(msg);
}

bool mp::SftpServer::handle_write(SftpMessage& msg)
{
    const auto handle = get_handle<NamedFd>(msg);
    if (handle == nullptr)
    {
        mpl::trace(category, "{}: bad handle requested", __FUNCTION__);
        return reply_bad_handle(msg, "write");
    }

    const auto& [path, file] = *handle;

    auto data = msg.data();
    if (!data)
    {
        mpl::trace(category, "{}: no data for {:?}", __FUNCTION__, path.string());
        return reply_failure(msg);
    }

    if (MP_FILEOPS.lseek(file, msg.offset(), SEEK_SET) == -1)
    {
        mpl::trace(category,
                   "{}: cannot seek to position {} in {:?}",
                   __FUNCTION__,
                   msg.offset(),
                   path.string());
        return reply_failure(msg);
    }

    do
    {
        const auto r = MP_FILEOPS.write(file, data->data(), data->size());
        if (r == -1)
        {
            mpl::trace(category,
                       "{}: write failed for {:?}: {}",
                       __FUNCTION__,
                       path.string(),
                       std::strerror(errno));
            return reply_failure(msg);
        }

        data->remove_prefix(r);
    } while (!data->empty()); // TODO refuse consecutive writes of zero bytes to avoid busy-spins

    return reply_ok(msg);
}

bool mp::SftpServer::handle_extended(SftpMessage& msg)
{
    const auto submessage = msg.submessage();
    if (!submessage)
    {
        mpl::trace(category, "{}: invalid submesage requested", __FUNCTION__);
        return reply_failure(msg);
    }

    const auto method = *submessage;
    if (method == "hardlink@openssh.com")
    {
        const auto old_name = get_validated_path(msg);
        if (!old_name.has_value())
            return reply_perm_denied(msg);
        const auto data = msg.data();
        if (!data)
        {
            mpl::trace(category, "{}: no link path for {:?}", __FUNCTION__, old_name->string());
            return reply_failure(msg);
        }

        const auto new_name = get_absolute_path(*data);

        if (!validate_path(new_name, follows_symlinks(msg.type())))
        {
            mpl::trace(category,
                       "{}: cannot validate path {:?} against source {:?}",
                       __FUNCTION__,
                       new_name.string(),
                       source_path.string());
            return reply_perm_denied(msg);
        }

        QFileInfo file_info{*old_name};
        if (!has_id_mappings_for(file_info))
        {
            mpl::trace(category,
                       "{}: cannot access path {:?} without id mapping: permission denied",
                       __FUNCTION__,
                       old_name->string());
            return reply_perm_denied(msg);
        }

        if (!MP_PLATFORM.link(old_name->string().c_str(), new_name.string().c_str()))
        {
            mpl::trace(category,
                       "{}: failed creating link from {:?} to {:?}",
                       __FUNCTION__,
                       old_name->string(),
                       new_name.string());
            return reply_failure(msg);
        }
    }
    else if (method == "posix-rename@openssh.com")
    {
        return handle_rename(msg);
    }
    else
    {
        mpl::trace(category, "Unhandled extended method requested: {:?}", method);
        return reply_unsupported(msg);
    }

    return reply_ok(msg);
}

template <typename T>
T* multipass::SftpServer::get_handle(sftp_client_message msg)
{
    return find_handle<T>(MP_LIBSSH.sftp_handle(msg->sftp, msg->handle));
}

template <typename T>
T* multipass::SftpServer::get_handle(const SftpMessage& msg)
{
    return find_handle<T>(msg.handle());
}

template <typename T, typename Self>
auto& multipass::SftpServer::open_handles(this Self& self)
{
    if constexpr (std::is_same_v<T, NamedFd>)
        return self.open_file_handles;
    else
        return self.open_dir_handles;
}

template <typename T>
T* multipass::SftpServer::find_handle(void* id) const
{
    const auto& handles = open_handles<T>();
    const auto it = handles.find(id);
    return it == handles.end() ? nullptr : it->second.get();
}

template <typename T>
bool multipass::SftpServer::reply_handle(SftpMessage& msg,
                                         std::unique_ptr<T> native_handle,
                                         std::string_view request)
{
    using enum SftpMessage::HandleReplyResult;

    const auto id = native_handle.get();
    switch (msg.reply_handle(id)) // NOLINT(CppDefaultCaseNotHandledInSwitchStatement)
    {
    case sent:
        open_handles<T>().emplace(id, std::move(native_handle));
        return true;
    case registration_failed:
        mpl::trace(category, "Cannot allocate handle for {}()", request);
        return reply_failure(msg);
    case send_failed:
        return false;
        // default: left out on purpose to catch newly added values at compilation
    }

    mp::utils::UNREACHABLE("unknown handle reply result");
}
