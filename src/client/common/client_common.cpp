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

#include <multipass/cli/client_common.h>
#include <multipass/constants.h>
#include <multipass/exceptions/autostart_setup_exception.h>
#include <multipass/exceptions/file_open_failed_exception.h>
#include <multipass/exceptions/settings_exceptions.h>
#include <multipass/file_ops.h>
#include <multipass/format.h>
#include <multipass/logging/log.h>
#include <multipass/logging/standard_logger.h>
#include <multipass/platform.h>
#include <multipass/settings/basic_setting_spec.h>
#include <multipass/settings/bool_setting_spec.h>
#include <multipass/settings/custom_setting_spec.h>
#include <multipass/settings/persistent_settings_handler.h>
#include <multipass/settings/settings.h>
#include <multipass/standard_paths.h>
#include <multipass/utils.h>

#include <fmt/ostream.h>

namespace mp = multipass;
namespace mpl = multipass::logging;

namespace
{
const auto client_root = QStringLiteral("client");

QString petenv_interpreter(QString val)
{
    if (!val.isEmpty() && !mp::utils::valid_hostname(val.toStdString()))
        throw mp::InvalidSettingException{mp::petenv_key, val, "Invalid hostname"};

    return val;
}

mp::ReturnCode return_code_for(const grpc::StatusCode& code)
{
    return code == grpc::StatusCode::UNAVAILABLE ? mp::ReturnCode::DaemonFail
                                                 : mp::ReturnCode::CommandFail;
}

std::string message_box(const std::string& message)
{
    std::string::size_type divider_length = 50;
    {
        std::istringstream m(message);
        std::string s;
        while (getline(m, s, '\n'))
        {
            divider_length = std::max(divider_length, s.length());
        }
    }

    const auto divider = std::string(divider_length, '#');

    return '\n' + divider + '\n' + message + '\n' + divider + '\n';
}

} // namespace

std::shared_ptr<grpc::ChannelCredentials> mp::client::get_ssl_credentials(
    const mp::CertProvider& cert_provider)
{
    const auto root_cert_path = MP_PLATFORM.get_root_cert_path();
    std::string root_cert;

    try
    {
        root_cert = MP_UTILS.contents_of(root_cert_path.u8string().c_str());
    }
    catch (const mp::FileOpenFailedException&)
    {
        // a missing cert is fine, as some commands (e.g. help) don't need the daemon
        std::error_code err;
        if (MP_FILEOPS.status(root_cert_path, err).type() != mp::fs::file_type::not_found)
            throw;
    }

    // empty roots would make gRPC trust the default CAs; null credentials fail all calls
    if (root_cert.empty())
        return nullptr;

    auto opts = grpc::SslCredentialsOptions();

    opts.pem_root_certs = root_cert;
    opts.pem_cert_chain = cert_provider.PEM_certificate();
    opts.pem_private_key = cert_provider.PEM_signing_key();

    return grpc::SslCredentials(opts);
}

mp::ReturnCode mp::cmd::standard_failure_handler_for(const std::string& command,
                                                     std::ostream& cerr,
                                                     const grpc::Status& status,
                                                     const std::string& error_details)
{
    const auto trimmed =
        std::string_view(error_details).substr(0, error_details.find_last_not_of("\r\n") + 1);

    fmt::print(cerr,
               "{} failed: {}\n{}",
               command,
               status.error_message(),
               trimmed.empty() ? "" : fmt::format("{}\n", trimmed));

    return return_code_for(status.error_code());
}

bool mp::cmd::update_available(const mp::UpdateInfo& update_info)
{
    return update_info.version() != "";
}

std::string mp::cmd::update_notice(const mp::UpdateInfo& update_info)
{
    return ::message_box(fmt::format("{}\n{}\n\nGo here for more information: {}",
                                     update_info.title(),
                                     update_info.description(),
                                     update_info.url()));
}

/*
 * We make up our own file name to
 *   a) avoid unknown org/domain in path;
 *   b) keep settings-file locations consistent among daemon and client
 * Example: ${HOME}/.config/multipass/multipass.conf
 */
QString mp::client::persistent_settings_filename()
{
    static const auto file_pattern =
        QStringLiteral("%2%1").arg(mp::settings_extension); // note the order
    static const auto user_config_path =
        QDir{MP_STDPATHS.writableLocation(mp::StandardPaths::GenericConfigLocation)};
    static const auto dir_path = QDir{user_config_path.absoluteFilePath(mp::client_name)};
    static const auto path = dir_path.absoluteFilePath(file_pattern.arg(mp::client_name));

    return path;
}

void mp::client::register_global_settings_handlers()
{
    auto settings =
        MP_PLATFORM
            .extra_client_settings(); // platform settings override inserts with the same key below
    settings.insert(
        std::make_unique<CustomSettingSpec>(mp::petenv_key, petenv_default, petenv_interpreter));

    MP_SETTINGS.register_handler(
        std::make_unique<PersistentSettingsHandler>(persistent_settings_filename(),
                                                    std::move(settings)));
}

std::shared_ptr<grpc::Channel> mp::client::make_channel(const std::string& server_address,
                                                        const mp::CertProvider& cert_provider)
{
    return make_channel(server_address, get_ssl_credentials(cert_provider));
}

std::shared_ptr<grpc::Channel> mp::client::make_channel(
    const std::string& server_address,
    const std::shared_ptr<grpc::ChannelCredentials>& credentials)
{
    grpc::ChannelArguments channel_args;
    channel_args.SetString(GRPC_ARG_DEFAULT_AUTHORITY, "localhost");
    return grpc::CreateCustomChannel(server_address, credentials, channel_args);
}

std::string mp::client::get_server_address()
{
    const auto address = qgetenv("MULTIPASS_SERVER_ADDRESS").toStdString();
    if (!address.empty())
    {
        mp::utils::validate_server_address(address);
        return address;
    }

    return mp::platform::default_server_address();
}

std::unique_ptr<mp::SSLCertProvider> mp::client::get_cert_provider()
{
    auto data_location{MP_STDPATHS.writableLocation(StandardPaths::GenericDataLocation)};
    auto common_client_cert_dir_path{data_location + common_client_cert_dir};

    return std::make_unique<SSLCertProvider>(common_client_cert_dir_path);
}

void mp::client::set_logger()
{
    set_logger(mpl::Level::info);
}

void mp::client::set_logger(mpl::Level verbosity)
{
    mpl::set_logger(std::make_shared<mpl::StandardLogger>(verbosity));
}

void mp::client::post_setup()
{
    platform::sync_winterm_profiles();
}
