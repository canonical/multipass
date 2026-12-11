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

#include <multipass/ssh/sftp_client.h>

#include "ssh_client_key_provider.h"
#include <multipass/file_ops.h>
#include <multipass/logging/log.h>
#include <multipass/platform.h>
#include <multipass/ssh/libssh_wrapper.h>
#include <multipass/ssh/plain_ssh_session.h>
#include <multipass/ssh/sftp_utils.h>
#include <multipass/ssh/throw_on_error.h>
#include <multipass/utils.h>

#include <algorithm>
#include <array>
#include <fcntl.h>
#include <fmt/std.h>
#include <functional>
#include <iterator>
#include <string_view>

#include <QRegularExpression>

constexpr int file_mode = 0664;
const std::string stream_file_name{"stream_output.dat"};
const char* log_category = "sftp";

namespace
{
bool has_wildcards(const std::string_view value)
{
    return value.find_first_of("*?[") != std::string_view::npos;
}

std::vector<std::string> split_remote_path(const std::string_view path)
{
    std::vector<std::string> components;
    for (std::size_t begin = 0; begin < path.size();)
    {
        begin = path.find_first_not_of('/', begin);
        if (begin == std::string_view::npos)
            break;

        const auto end = path.find('/', begin);
        components.emplace_back(path.substr(begin, end - begin));
        begin = end;
    }
    return components;
}

std::string append_remote_component(const std::string_view path, const std::string_view component)
{
    if (path.empty())
        return std::string{component};
    if (path == "/")
        return fmt::format("/{}", component);
    return fmt::format("{}/{}", path, component);
}

bool wildcard_matches(const std::string_view pattern,
                      const std::string_view name,
                      const QRegularExpression& expression)
{
    if (name.starts_with('.') && !pattern.starts_with('.'))
        return false;

    return expression.match(QString::fromStdString(std::string{name})).hasMatch();
}
} // namespace

namespace multipass
{
namespace
{
enum class RemoteEntryType
{
    missing,
    non_directory,
    directory,
};

RemoteEntryType remote_entry_type(sftp_session sftp, const std::string& path)
{
    if (auto attr = mp_sftp_stat(sftp, path.c_str()))
        return attr->type == SSH_FILEXFER_TYPE_DIRECTORY ? RemoteEntryType::directory
                                                         : RemoteEntryType::non_directory;

    // A missing entry simply stops matching; other failures, such as permission problems,
    // must not silently truncate the transfer.
    if (MP_LIBSSH.sftp_get_error(sftp) != SSH_FX_NO_SUCH_FILE)
        throw SFTPError{"cannot access remote path '{}': {}",
                        path,
                        MP_LIBSSH.ssh_get_error(sftp->session)};

    return RemoteEntryType::missing;
}
} // namespace

namespace mpl = logging;

SFTPSessionUPtr make_sftp_session(ssh_session session)
{
    auto sftp = mp_sftp_new(session);
    if (!sftp)
        throw std::runtime_error(fmt::format("[sftp] could not create new sftp session: {}",
                                             MP_LIBSSH.ssh_get_error(session)));

    return sftp;
}

SFTPClient::SFTPClient(const std::string& host,
                       int port,
                       const std::string& username,
                       const std::string& priv_key_blob)
    : SFTPClient{std::make_unique<PlainSSHSession>(host,
                                                   port,
                                                   username,
                                                   SSHClientKeyProvider(priv_key_blob))}
{
}

SFTPClient::SFTPClient(SSHSessionUPtr ssh_session_obj)
    : ssh_session_obj{std::move(ssh_session_obj)}, sftp{make_sftp_session(*this->ssh_session_obj)}
{
    SSH::throw_on_error(sftp,
                        *this->ssh_session_obj,
                        "[sftp] init failed",
                        std::bind_front(&Libssh::sftp_init, &Libssh::instance()));
}

bool SFTPClient::is_remote_dir(const fs::path& path)
{
    const auto remote_path = path.generic_string();
    auto attr = mp_sftp_stat(sftp.get(), remote_path.c_str());
    return attr && attr->type == SSH_FILEXFER_TYPE_DIRECTORY;
}

std::vector<fs::path> SFTPClient::expand_remote_path(const fs::path& path)
{
    const auto remote_path = path.generic_string();

    // A literal path takes precedence, so names containing wildcard characters (such as
    // "a_[0].txt") can still be transferred without escaping the brackets.
    if (!has_wildcards(remote_path) || mp_sftp_stat(sftp.get(), remote_path.c_str()))
        return {path};

    auto candidates = std::vector<std::string>{remote_path.starts_with('/') ? "/" : ""};
    auto expanded_pattern = false;

    for (const auto& component : split_remote_path(remote_path))
    {
        if (!has_wildcards(component))
        {
            std::transform(candidates.begin(),
                           candidates.end(),
                           candidates.begin(),
                           [&component](const auto& candidate) {
                               return append_remote_component(candidate, component);
                           });

            if (expanded_pattern)
            {
                std::erase_if(candidates, [this](const auto& candidate) {
                    return remote_entry_type(sftp.get(), candidate) == RemoteEntryType::missing;
                });
                if (candidates.empty())
                    throw SFTPError{"no matches found: {}", path};
            }
            continue;
        }

        std::vector<std::string> matches;
        const QRegularExpression expression{
            QRegularExpression::wildcardToRegularExpression(QString::fromStdString(component))};
        for (const auto& candidate : candidates)
        {
            const auto directory_path = candidate.empty() ? "." : candidate;
            auto directory = mp_sftp_opendir(sftp.get(), directory_path.c_str());
            if (!directory)
            {
                // Once a wildcard has been expanded, a candidate may be a regular file that
                // matched it; descending into it then legitimately fails. OpenSSH reports
                // ENOTDIR as SSH_FX_NO_SUCH_FILE, so only that error is treated as a
                // non-matching branch. Permission or connection failures must fail the
                // transfer instead of silently dropping matches.
                // TODO: distinguish a vanished entry from a non-directory; SFTP v3 reports
                // both as SSH_FX_NO_SUCH_FILE.
                if (expanded_pattern && MP_LIBSSH.sftp_get_error(sftp.get()) == SSH_FX_NO_SUCH_FILE)
                    continue;

                throw SFTPError{"cannot open remote directory '{}': {}",
                                directory_path,
                                MP_LIBSSH.ssh_get_error(sftp->session)};
            }

            while (auto entry = mp_sftp_readdir(sftp.get(), directory.get()))
            {
                const std::string_view name{entry->name};
                if (name != "." && name != ".." && wildcard_matches(component, name, expression))
                    matches.emplace_back(append_remote_component(candidate, name));
            }

            if (!MP_LIBSSH.sftp_dir_eof(directory.get()))
                throw SFTPError{"cannot read remote directory '{}': {}",
                                directory_path,
                                MP_LIBSSH.ssh_get_error(sftp->session)};
        }

        if (matches.empty())
            throw SFTPError{"no matches found: {}", path};

        std::sort(matches.begin(), matches.end());
        matches.erase(std::unique(matches.begin(), matches.end()), matches.end());
        candidates = std::move(matches);
        expanded_pattern = true;
    }

    // Splitting the pattern drops a trailing slash, so restore its meaning here: a source
    // ending in '/' only matches directories.
    if (remote_path.ends_with('/'))
    {
        std::erase_if(candidates, [this](const auto& candidate) {
            return remote_entry_type(sftp.get(), candidate) != RemoteEntryType::directory;
        });

        if (candidates.empty())
            throw SFTPError{"no matches found: {}", path};
    }

    std::vector<fs::path> paths;
    paths.reserve(candidates.size());
    std::transform(candidates.begin(),
                   candidates.end(),
                   std::back_inserter(paths),
                   [](auto& candidate) { return fs::path{std::move(candidate)}; });
    return paths;
}

bool SFTPClient::push(const fs::path& source_path, const fs::path& target_path, const Flags flags)
try
{
    auto source = source_path.string();
    utils::trim_end(source,
                    [](char ch) { return ch == '/' || ch == fs::path::preferred_separator; });

    std::error_code err;
    if (MP_FILEOPS.is_directory(source_path, err) && !err)
    {
        if (!flags.testFlag(Flag::Recursive))
            throw SFTPError{"omitting local directory {}: recursive mode not specified",
                            source_path};

        auto full_target_path =
            MP_SFTPUTILS.get_remote_dir_target(sftp.get(),
                                               source,
                                               target_path,
                                               flags.testFlag(SFTPClient::Flag::MakeParent));
        return push_dir(source, full_target_path);
    }
    else if (err)
        throw SFTPError{"cannot access {}: {}", source_path, err.message()};

    auto full_target_path =
        MP_SFTPUTILS.get_remote_file_target(sftp.get(),
                                            source,
                                            target_path,
                                            flags.testFlag(SFTPClient::Flag::MakeParent));
    push_file(source, full_target_path);
    return true;
}
catch (const SFTPError& e)
{
    mpl::log_message(mpl::Level::error, log_category, e.what());
    return false;
}

bool SFTPClient::pull(const fs::path& source_path, const fs::path& target_path, const Flags flags)
try
{
    auto source = source_path.generic_string();
    utils::trim_end(source, [](char ch) { return ch == '/'; });

    if (is_remote_dir(source_path))
    {
        if (!flags.testFlag(Flag::Recursive))
            throw SFTPError{"omitting remote directory {}: recursive mode not specified",
                            source_path};

        auto full_target_path =
            MP_SFTPUTILS.get_local_dir_target(source,
                                              target_path,
                                              flags.testFlag(SFTPClient::Flag::MakeParent));
        return pull_dir(source, full_target_path);
    }

    auto full_target_path =
        MP_SFTPUTILS.get_local_file_target(source,
                                           target_path,
                                           flags.testFlag(SFTPClient::Flag::MakeParent));
    pull_file(source, full_target_path);
    return true;
}
catch (const SFTPError& e)
{
    mpl::log_message(mpl::Level::error, log_category, e.what());
    return false;
}

void SFTPClient::push_file(const fs::path& source_path, const fs::path& target_path)
{
    auto local_file = MP_FILEOPS.open_read(source_path, std::ios_base::in | std::ios_base::binary);
    if (local_file->fail())
        throw SFTPError{"cannot open local file {}: {}", source_path, strerror(errno)};

    do_push_file(*local_file, target_path);

    std::error_code _;
    auto status = MP_FILEOPS.status(source_path, _);
    if (MP_LIBSSH.sftp_chmod(sftp.get(),
                             target_path.string().c_str(),
                             static_cast<mode_t>(status.permissions())) != SSH_FX_OK)
        throw SFTPError{"cannot set permissions for remote file {}: {}",
                        target_path,
                        MP_LIBSSH.ssh_get_error(sftp->session)};

    if (local_file->fail() && !local_file->eof())
        throw SFTPError{"cannot read from local file {}: {}", source_path, strerror(errno)};
}

void SFTPClient::pull_file(const fs::path& source_path, const fs::path& target_path)
{
    std::error_code existed_err;
    const auto pre_existed = MP_FILEOPS.exists(target_path, existed_err);
    if (existed_err)
        throw SFTPError{"Cannot determine if local file {} exists: {}",
                        target_path,
                        existed_err.message()};

    auto local_file = MP_FILEOPS.open_write(target_path,
                                            std::ios_base::out | std::ios_base::binary);
    if (local_file->fail())
        throw SFTPError{"cannot open local file {}: {}", target_path, strerror(errno)};

    do_pull_file(source_path, *local_file);

    if (!pre_existed)
    {
        const auto remote_source = source_path.generic_string();
        auto source_perms = mp_sftp_stat(sftp.get(), remote_source.c_str())->permissions;
        if (!MP_PLATFORM.set_permissions(target_path, static_cast<fs::perms>(source_perms)))
            throw SFTPError{"cannot set permissions for local file {}", target_path};
    }

    if (local_file->fail())
        throw SFTPError{"cannot write to local file {}: {}", target_path, strerror(errno)};
}

bool SFTPClient::push_dir(const fs::path& source_path, const fs::path& target_path)
{
    auto success = true;
    std::error_code err;

    auto local_iter = MP_FILEOPS.recursive_dir_iterator(source_path, err);
    if (err)
        throw SFTPError{"cannot open local directory {}: {}", source_path, err.message()};

    std::vector<std::pair<fs::path, fs::perms>> subdirectory_perms{
        {target_path, MP_FILEOPS.status(source_path, err).permissions()}};

    while (local_iter->hasNext())
    {
        try
        {
            const auto& entry = local_iter->next();
            auto remote_file_str = entry.path().u8string().replace(0,
                                                                   source_path.u8string().size(),
                                                                   target_path.u8string());
            std::replace(remote_file_str.begin(),
                         remote_file_str.end(),
                         (char)fs::path::preferred_separator,
                         '/');
            const fs::path remote_file_path{remote_file_str};

            const auto status = entry.symlink_status();
            switch (status.type())
            {
            case fs::file_type::regular:
            {
                push_file(entry.path(), remote_file_path);
                break;
            }
            case fs::file_type::directory:
            {
                if (MP_LIBSSH.sftp_mkdir(sftp.get(), remote_file_path.string().c_str(), 0777) !=
                        SSH_OK &&
                    MP_LIBSSH.sftp_get_error(sftp.get()) != SSH_FX_FILE_ALREADY_EXISTS)
                    throw SFTPError{"cannot create remote directory {:?}: {}",
                                    remote_file_path,
                                    MP_LIBSSH.ssh_get_error(sftp->session)};

                subdirectory_perms.emplace_back(remote_file_path, status.permissions());
                break;
            }
            case fs::file_type::symlink:
            {
                auto link_target = MP_FILEOPS.read_symlink(entry.path(), err);
                if (err)
                    throw SFTPError{"cannot read local link {}: {}", entry.path(), err.message()};

                auto remote_file_info =
                    mp_sftp_lstat(sftp.get(), remote_file_path.string().c_str());
                if (remote_file_info && remote_file_info->type == SSH_FILEXFER_TYPE_DIRECTORY)
                    throw SFTPError{"cannot overwrite remote directory {:?} with non-directory",
                                    remote_file_path};

                if ((MP_LIBSSH.sftp_unlink(sftp.get(), remote_file_path.string().c_str()) !=
                         SSH_FX_OK &&
                     MP_LIBSSH.sftp_get_error(sftp.get()) != SSH_FX_NO_SUCH_FILE) ||
                    MP_LIBSSH.sftp_symlink(sftp.get(),
                                           link_target.string().c_str(),
                                           remote_file_path.string().c_str()) != SSH_FX_OK)
                    throw SFTPError{"cannot create remote symlink {:?}: {}",
                                    remote_file_path,
                                    MP_LIBSSH.ssh_get_error(sftp->session)};
                break;
            }
            default:
                throw SFTPError{"cannot copy {}: not a regular file", entry.path()};
            }
        }
        catch (const SFTPError& e)
        {
            mpl::log_message(mpl::Level::error, log_category, e.what());
            success = false;
        }
    }

    for (auto it = subdirectory_perms.crbegin(); it != subdirectory_perms.crend(); ++it)
    {
        const auto& [path, perms] = *it;
        if (MP_LIBSSH.sftp_chmod(sftp.get(), path.string().c_str(), static_cast<mode_t>(perms)) !=
            SSH_FX_OK)
        {
            mpl::error(log_category,
                       "cannot set permissions for remote directory {}: {}",
                       path,
                       MP_LIBSSH.ssh_get_error(sftp->session));
            success = false;
        }
    }

    return success;
}

bool SFTPClient::pull_dir(const fs::path& source_path, const fs::path& target_path)
{
    auto success = true;
    std::error_code err;

    auto remote_iter = MP_SFTPUTILS.make_SFTPDirIterator(sftp.get(), source_path);

    std::vector<std::pair<fs::path, mode_t>> subdirectory_perms;

    const auto normalized_target = MP_FILEOPS.weakly_canonical(target_path);
    while (remote_iter->hasNext())
    {
        try
        {
            const auto entry = remote_iter->next();
            const auto filename_component = fs::path(entry->name).lexically_relative(source_path);
            const auto normalized_local_file = MP_FILEOPS.weakly_canonical(target_path /
                                                                           filename_component);
            auto [it_base, it_path] = std::mismatch(normalized_target.begin(),
                                                    normalized_target.end(),
                                                    normalized_local_file.begin(),
                                                    normalized_local_file.end());
            if (it_base != normalized_target.end())
                throw SFTPError{"remote entry {:?} would be written outside {}",
                                std::string_view{entry->name},
                                target_path};

            switch (entry->type)
            {
            case SSH_FILEXFER_TYPE_REGULAR:
            {
                pull_file(entry->name, normalized_local_file);
                break;
            }
            case SSH_FILEXFER_TYPE_DIRECTORY:
            {
                const auto pre_existed = MP_FILEOPS.exists(normalized_local_file, err);

                if (MP_FILEOPS.create_directory(normalized_local_file, err); err)
                    throw SFTPError{"cannot create local directory {}: {}",
                                    normalized_local_file,
                                    err.message()};

                if (!pre_existed)
                    subdirectory_perms.emplace_back(normalized_local_file, entry->permissions);
                break;
            }
            case SSH_FILEXFER_TYPE_SYMLINK:
            {
                auto link_target = mp_sftp_readlink(sftp.get(), entry->name);
                if (!link_target)
                    throw SFTPError{"cannot read remote link \"{}\": {}",
                                    entry->name,
                                    MP_LIBSSH.ssh_get_error(sftp->session)};

                if (MP_FILEOPS.is_directory(normalized_local_file, err))
                    throw SFTPError{"cannot overwrite local directory {} with non-directory",
                                    normalized_local_file};

                if (MP_FILEOPS.remove(normalized_local_file, err); !err)
                    if (MP_FILEOPS.create_symlink(link_target.get(), normalized_local_file, err);
                        !err)
                        break;

                throw SFTPError{"cannot create local symlink {}: {}",
                                normalized_local_file,
                                err.message()};
            }
            default:
                throw SFTPError{"cannot copy \"{}\": not a regular file", entry->name};
            }
        }
        catch (const SFTPError& e)
        {
            mpl::log_message(mpl::Level::error, log_category, e.what());
            success = false;
        }
    }

    for (auto it = subdirectory_perms.crbegin(); it != subdirectory_perms.crend(); ++it)
    {
        const auto& [path, perms] = *it;
        if (!MP_PLATFORM.set_permissions(path, static_cast<fs::perms>(perms)))
        {
            mpl::error(log_category, "cannot set permissions for local directory {}", path);
            success = false;
        }
    }

    return success;
}

void SFTPClient::from_cin(std::istream& cin, const fs::path& target_path, bool make_parent)
{
    auto full_target_path =
        MP_SFTPUTILS.get_remote_file_target(sftp.get(), stream_file_name, target_path, make_parent);
    do_push_file(cin, full_target_path);
}

void SFTPClient::to_cout(const fs::path& source_path, std::ostream& cout)
{
    do_pull_file(source_path, cout);
}

void SFTPClient::do_push_file(std::istream& source, const fs::path& target_path)
{
    auto remote_file = mp_sftp_open(sftp.get(),
                                    target_path.string().c_str(),
                                    O_WRONLY | O_CREAT | O_TRUNC,
                                    file_mode);
    if (!remote_file)
        throw SFTPError{"cannot open remote file {}: {}",
                        target_path,
                        MP_LIBSSH.ssh_get_error(sftp->session)};

    // create an uninitialized buffer to use.
    const auto max_write = mp_sftp_limits(sftp.get())->max_write_length;
    const std::unique_ptr<char[]> buffer{new char[max_write]};

    while (auto r = source.read(buffer.get(), max_write).gcount())
        if (MP_LIBSSH.sftp_write(remote_file.get(), buffer.get(), r) < 0)
            throw SFTPError{"cannot write to remote file {}: {}",
                            target_path,
                            MP_LIBSSH.ssh_get_error(sftp->session)};
}

void SFTPClient::do_pull_file(const fs::path& source_path, std::ostream& target)
{
    const auto remote_path = source_path.generic_string();
    auto remote_file = mp_sftp_open(sftp.get(), remote_path.c_str(), O_RDONLY, 0);
    if (!remote_file)
        throw SFTPError{"cannot open remote file {}: {}",
                        source_path,
                        MP_LIBSSH.ssh_get_error(sftp->session)};

    // create an uninitialized buffer to use.
    const auto max_read = mp_sftp_limits(sftp.get())->max_read_length;
    const std::unique_ptr<char[]> buffer{new char[max_read]};

    while (auto r = MP_LIBSSH.sftp_read(remote_file.get(), buffer.get(), max_read))
    {
        if (r < 0)
            throw SFTPError{"cannot read from remote file {}: {}",
                            source_path,
                            MP_LIBSSH.ssh_get_error(sftp->session)};

        target.write(buffer.get(), r);
    }
}

} // namespace multipass
