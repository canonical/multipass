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

#include <multipass/logging/log_location.h>
#include <multipass/network_interface_info.h>
#include <multipass/path.h>
#include <multipass/singleton.h>
#include <multipass/virtual_machine.h>

#include <fmt/base.h>

#include <yaml-cpp/yaml.h>

#include <chrono>
#include <cstdlib>
#include <filesystem>
#include <functional>
#include <future>
#include <ranges>
#include <source_location>
#include <string>
#include <string_view>
#include <vector>

#include <QDir>
#include <QString>
#include <QStringList>
#include <QTemporaryFile>
#include <QVariant>

#define MP_UTILS multipass::Utils::instance()

namespace multipass
{

// Fwd decl
class VirtualMachine;
class SSHSession;

namespace utils
{

// Marks code that should never be reached: logs the location and aborts.
[[noreturn]] inline void UNREACHABLE(std::string_view message,
                                     std::source_location loc = std::source_location::current())
{
    logging::log_location(logging::Level::error,
                          logging::detail::with_source_location<std::string_view>("FATAL", loc),
                          "Reached unreachable code: {}",
                          message);
    std::abort();
}

// enum types
enum class QuoteType
{
    no_quotes,
    quote_every_arg
};

enum class TimeoutAction
{
    retry,
    done
};

enum class SplitBehavior
{
    keep_empty,
    skip_empty
};

// filesystem and path helpers
QDir base_dir(const QString& path);
bool is_dir(const std::filesystem::path& path);
QString backend_directory_path(const Path& path, const QString& subdirectory);
std::string contents_of(const multipass::Path& file_path);

// path normalization: returns the lexically-normal form of the path with any trailing directory
// separator removed. The string overloads additionally convert directory separators to generic
// form ("/").
std::filesystem::path normalize_path(const std::filesystem::path& path);
std::string normalize_path(const std::string& path);
QString normalize_path(const QString& path);

// filesystem mount helpers
void make_target_dir(SSHSession& session,
                     const std::string& root,
                     const std::string& relative_target);
void set_owner_for(SSHSession& session,
                   const std::string& root,
                   const std::string& relative_target,
                   int vm_user,
                   int vm_group);
std::string get_resolved_target(SSHSession& session, const std::string& target);
std::pair<std::string, std::string> get_path_split(SSHSession& session, const std::string& target);

// special-file helpers
void check_and_create_config_file(const QString& config_file_path);

// command and process helpers
std::string to_cmd(const std::vector<std::string>& args, QuoteType type);
void process_throw_on_error(const QString& program,
                            const QStringList& arguments,
                            fmt::format_string<std::string> message,
                            const QString& category = "utils",
                            const int timeout = 30000);
bool process_log_on_error(const QString& program,
                          const QStringList& arguments,
                          fmt::format_string<std::string> message,
                          const QString& category,
                          multipass::logging::Level level = multipass::logging::Level::debug,
                          const int timeout = 30000);

bool expects_shutdown_from_cloud_init(const YAML::Node& user_data_config);

// networking helpers
void validate_server_address(const std::string& value);
bool valid_hostname(const std::string& name_string);
std::string generate_mac_address();
bool valid_mac_address(const std::string& mac);
std::optional<std::array<std::uint8_t, 6>> parse_mac_address(std::string mac);

std::optional<NetworkInterfaceInfo> find_bridge_with(
    const std::vector<NetworkInterfaceInfo>& networks,
    const std::string& target_network,
    const std::string& bridge_type);

// string helpers
bool has_only_digits(const std::string& value);

template <typename Str>
concept mutable_type = !std::is_const_v<std::remove_reference_t<Str>>;

template <mutable_type Str, typename Filter>
Str trim_begin(Str&& s, Filter&& filter);
template <mutable_type Str>
Str trim_begin(Str&& s);
template <mutable_type Str, typename Filter>
Str trim_end(Str&& s, Filter&& filter);
template <mutable_type Str>
Str trim_end(Str&& s);
template <mutable_type Str, typename Filter>
Str trim(Str&& s, Filter&& filter);
template <mutable_type Str>
Str trim(Str&& s);
bool iequals(std::string_view lhs, std::string_view rhs);
bool istarts_with(std::string_view str, std::string_view prefix);
std::string& trim_newline(std::string& s);
std::string escape_for_shell(const std::string& s);
std::vector<std::string> split(const std::string& string,
                               const std::string& delimiter,
                               SplitBehavior behavior = SplitBehavior::keep_empty);
std::string match_line_for(const std::string& output, const std::string& matcher);

// enum helpers
template <typename RegisteredQtEnum>
QString qenum_to_qstring(RegisteredQtEnum val);
template <typename RegisteredQtEnum>
std::string qenum_to_string(RegisteredQtEnum val);

// other helpers
QString get_multipass_storage();
std::string make_uuid(const std::optional<std::string>& seed = std::nullopt);

template <typename OnTimeoutCallable, typename TryAction, typename... Args>
void try_action_for(OnTimeoutCallable&& on_timeout,
                    std::chrono::milliseconds timeout,
                    TryAction&& try_action,
                    Args&&... args);

template <typename T>
bool is_default_constructed(const T& input_type)
{
    return input_type == T{};
}

// simplified parallel transform, it takes a std container and a unary operation and
// returns a std::vector<OutputValueType> where the OutputValueType is the unary operation return
// type There are two options of the return types, one is the one below and the other one is auto.
// Eventually, I went with the std::invoke_result_t based one because it makes the function
// signature more expressive despite the fact that it makes
// std::invoke_result_t<std::decay_t<UnaryOperation>, InputValueType> code duplicate.
template <typename Container, typename UnaryOperation>
std::vector<std::invoke_result_t<std::decay_t<UnaryOperation>, typename Container::value_type>>
parallel_transform(const Container& input_container, UnaryOperation&& unary_op)
{
    using InputValueType = typename Container::value_type;
    using OutputValueType = std::invoke_result_t<std::decay_t<UnaryOperation>, InputValueType>;
    const auto num_elements = input_container.size();

    // Pre-allocate space for futures
    std::vector<std::future<OutputValueType>> futures(num_elements);

    int index = 0;
    for (const auto& item : input_container)
    {
        futures[index++] = std::async(std::launch::async, unary_op, std::cref(item));
    }

    std::vector<OutputValueType> results;
    for (auto& fut : futures)
    {
        auto item = fut.get();
        if (!is_default_constructed(item))
        {
            results.emplace_back(std::move(item));
        }
    }

    return results;
}

template <typename Container, typename UnaryOperation>
void parallel_for_each(Container& input_container, UnaryOperation&& unary_op)
{
    const auto num_elements = input_container.size();
    std::vector<std::future<void>> empty_futures;
    empty_futures.reserve(num_elements);

    for (auto& item : input_container)
    {
        empty_futures.emplace_back(std::async(std::launch::async, unary_op, std::ref(item)));
    }

    for (auto& empty_future : empty_futures)
    {
        empty_future.get();
    }
}
} // namespace utils

class Utils : public Singleton<Utils>
{
public:
    Utils(const Singleton<Utils>::PrivatePass&) noexcept;

    virtual qint64 filesystem_bytes_available(const QString& data_directory) const;
    virtual void exit(int code) const;
    virtual std::string contents_of(const multipass::Path& file_path) const;
    virtual void make_file_with_content(const std::filesystem::path& file_name,
                                        const std::string& content,
                                        const bool& overwrite = false);
    virtual Path make_dir(const QDir& a_dir,
                          const QString& name,
                          std::filesystem::perms permissions = std::filesystem::perms::none) const;
    virtual Path make_dir(const QDir& dir,
                          std::filesystem::perms permissions = std::filesystem::perms::none) const;

    // command and process helpers
    virtual std::string run_cmd_for_output(const QString& cmd,
                                           const QStringList& args,
                                           const int timeout = 30000) const;
    virtual bool run_cmd_for_status(const QString& cmd,
                                    const QStringList& args,
                                    const int timeout = 30000) const;

    virtual Path derive_instances_dir(const Path& data_dir,
                                      const Path& backend_directory_name,
                                      const Path& instances_subdir) const;

    // system info helpers
    virtual std::string get_kernel_version() const;

    // scrypt hash generator
    virtual std::string generate_scrypt_hash_for(const std::string& passphrase) const;

    // virtual machine helpers
    [[nodiscard]] virtual bool is_running(const VirtualMachine::State& state) const;
    virtual std::string run_in_ssh_session(SSHSession& session,
                                           const std::string& cmd,
                                           bool whisper = false) const;
    virtual std::string reap_ssh_process(SSHProcess& proc) const;

    // various
    virtual std::vector<uint8_t> random_bytes(size_t len);
    virtual std::string make_uuid(const std::optional<std::string>& seed = std::nullopt) const;
    virtual void sleep_for(const std::chrono::milliseconds& ms) const;
    virtual bool is_ipv4_valid(const std::string& ipv4) const;

    virtual Path default_mount_target(const Path& source) const;
    virtual Path normalize_mount_target(Path target_mount_path) const;
    virtual bool invalid_target_path(const Path& target_path) const; // needs normalized input path
};
} // namespace multipass

namespace multipass::utils::detail
{
// see https://en.cppreference.com/w/cpp/string/byte/isspace#Notes
inline constexpr auto is_space = [](unsigned char c) { return std::isspace(c); };
} // namespace multipass::utils::detail

template <multipass::utils::mutable_type Str, typename Filter>
Str multipass::utils::trim_begin(Str&& s, Filter&& filter)
{
    const auto it = std::find_if_not(s.begin(), s.end(), std::forward<Filter>(filter));
    s.erase(s.begin(), it);
    return std::forward<Str>(s);
}

template <multipass::utils::mutable_type Str>
Str multipass::utils::trim_begin(Str&& s)
{
    return trim_begin(std::forward<Str>(s), detail::is_space);
}

template <multipass::utils::mutable_type Str, typename Filter>
Str multipass::utils::trim_end(Str&& s, Filter&& filter)
{
    auto rev_it = std::find_if_not(s.rbegin(), s.rend(), std::forward<Filter>(filter));
    s.erase(rev_it.base(), s.end());
    return std::forward<Str>(s);
}

template <multipass::utils::mutable_type Str>
Str multipass::utils::trim_end(Str&& s)
{
    return trim_end(std::forward<Str>(s), detail::is_space);
}

template <multipass::utils::mutable_type Str, typename Filter>
Str multipass::utils::trim(Str&& s, Filter&& filter)
{
    auto&& ret = trim_end(std::forward<Str>(s), filter);
    return trim_begin(std::forward<decltype(ret)>(ret), std::forward<Filter>(filter));
}

template <multipass::utils::mutable_type Str>
Str multipass::utils::trim(Str&& s)
{
    return trim(std::forward<Str>(s), detail::is_space);
}

inline bool multipass::utils::iequals(std::string_view lhs, std::string_view rhs)
{
    return std::ranges::equal(lhs, rhs, [](char c1, char c2) {
        return tolower(c1) == tolower(c2);
    });
}

template <typename OnTimeoutCallable, typename TryAction, typename... Args>
void multipass::utils::try_action_for(OnTimeoutCallable&& on_timeout,
                                      std::chrono::milliseconds timeout,
                                      TryAction&& try_action,
                                      Args&&... args)
{

    static_assert(
        std::is_same<decltype(try_action(std::forward<Args>(args)...)), TimeoutAction>::value,
        "");
    using namespace std::literals::chrono_literals;

    auto deadline = std::chrono::steady_clock::now() + timeout;
    while (std::chrono::steady_clock::now() < deadline)
    {
        if (try_action(std::forward<Args>(args)...) == TimeoutAction::done)
            return;

        // retry every second, until timeout - mock this to avoid sleeping at all in tests
        MP_UTILS.sleep_for(timeout < 1s ? timeout : 1s);
    }

    on_timeout();
}

template <typename RegisteredQtEnum>
QString multipass::utils::qenum_to_qstring(RegisteredQtEnum val)
{
    return QVariant::fromValue(val).toString();
}

template <typename RegisteredQtEnum>
std::string multipass::utils::qenum_to_string(RegisteredQtEnum val)
{
    return qenum_to_qstring(val).toStdString();
}
