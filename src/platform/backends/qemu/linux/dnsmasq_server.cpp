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

#include "dnsmasq_server.h"
#include "dnsmasq_process_spec.h"

#include <multipass/dhcp_release.h>
#include <multipass/format.h>
#include <multipass/logging/log.h>
#include <multipass/process/process.h>
#include <shared/linux/process_factory.h>

#include <QDir>

#include <algorithm>
#include <chrono>
#include <fstream>
#include <sstream>
#include <string_view>

namespace mp = multipass;
namespace mpl = multipass::logging;

namespace
{
constexpr auto immediate_wait = 100; // period to wait for immediate dnsmasq failures, in ms
constexpr auto log_category = "dnsmasq";

auto make_dnsmasq_process(const mp::Path& data_dir,
                          const mp::BridgeSubnetList& subnets,
                          const QString& conf_file_path)
{
    auto process_spec = std::make_unique<mp::DNSMasqProcessSpec>(data_dir, subnets, conf_file_path);
    return MP_PROCFACTORY.create_process(std::move(process_spec));
}

struct Lease
{
    std::string mac;
    mp::IPAddress ip;
    QString bridge;
    mp::IPAddress server;
};

std::vector<Lease> read_leases(const QString& data_dir,
                               const mp::BridgeSubnetList& subnets,
                               const std::optional<std::string_view> mac = std::nullopt)
{
    std::ifstream file{QDir(data_dir).filePath("dnsmasq.leases").toStdString()};
    std::vector<Lease> leases;
    std::string line;
    while (std::getline(file, line))
    {
        std::istringstream fields{line};
        std::string expiry, hw_addr, address;
        if (!(fields >> expiry >> hw_addr >> address) || (mac && hw_addr != *mac))
            continue;

        try
        {
            const mp::IPAddress ip{address};
            const auto it = std::ranges::find_if(subnets, [&ip](const auto& bridge_subnet) {
                return bridge_subnet.second.contains(ip);
            });
            if (it != subnets.end())
                leases.push_back({std::move(hw_addr), ip, it->first, it->second.min_address()});
        }
        catch (const std::invalid_argument&)
        {
            // dnsmasq also writes non-IPv4 records.
        }
    }
    return leases;
}

void release(const Lease& lease)
{
    if (!MP_DHCP_RELEASE.send_release(lease.mac,
                                      lease.ip,
                                      lease.server,
                                      lease.bridge.toStdString()))
        mpl::warn(log_category,
                  "failed to release ip addr {} with mac {}",
                  lease.ip.as_string(),
                  lease.mac);
}
} // namespace

mp::DNSMasqServer::DNSMasqServer(const Path& data_dir, const BridgeSubnetList& subnets)
    : data_dir{data_dir},
      subnets{subnets},
      conf_file{QDir(data_dir).absoluteFilePath("dnsmasq-XXXXXX.conf")}
{
    if (!conf_file.open())
        throw std::runtime_error("unable to create temporary dnsmasq conf file");
    conf_file.close();

    QFile dnsmasq_hosts(QDir(data_dir).filePath("dnsmasq.hosts"));
    if (!dnsmasq_hosts.exists())
    {
        if (!dnsmasq_hosts.open(QIODevice::WriteOnly))
            throw std::runtime_error(
                fmt::format("unable to create file {}", dnsmasq_hosts.filesystemFileName()));
    }

    dnsmasq_cmd = make_dnsmasq_process(data_dir, subnets, conf_file.fileName());
    start_dnsmasq();
}

mp::DNSMasqServer::~DNSMasqServer()
{
    using namespace std::chrono_literals;

    constexpr static auto terminate_timeout = 10000ms;
    constexpr static auto kill_timeout = 5000ms;

    if (dnsmasq_cmd && dnsmasq_cmd->running())
    {
        QObject::disconnect(finish_connection);

        mpl::debug(log_category, "terminating");
        dnsmasq_cmd->terminate();

        if (!dnsmasq_cmd->wait_for_finished(terminate_timeout))
        {
            mpl::info(log_category, "failed to terminate nicely, killing");
            dnsmasq_cmd->kill();

            if (!dnsmasq_cmd->wait_for_finished(kill_timeout))
            {
                mpl::warn(log_category, "failed to kill (timed out)");
            }
        }
    }
}

std::optional<mp::IPAddress> mp::DNSMasqServer::get_ip_for(const std::string& hw_addr)
{
    const auto leases = read_leases(data_dir, subnets, hw_addr);
    return leases.empty() ? std::nullopt : std::optional{leases.front().ip};
}

void mp::DNSMasqServer::release_mac(const std::string& hw_addr, const QString& bridge_name)
{
    const auto leases = read_leases(data_dir, subnets, hw_addr);
    const auto lease = std::ranges::find(leases, bridge_name, &Lease::bridge);
    if (lease != leases.end())
        release(*lease);
    else
        mpl::warn(log_category, "No lease for MAC {} on bridge {}", hw_addr, bridge_name);
}

void mp::DNSMasqServer::reconcile_leases(const std::unordered_set<std::string>& active_macs)
{
    // dnsmasq rewrites the lease file after each release; finish reading before sending any.
    for (const auto& lease : read_leases(data_dir, subnets))
    {
        if (!active_macs.contains(lease.mac))
            release(lease);
    }
}

void mp::DNSMasqServer::check_dnsmasq_running()
{
    if (!dnsmasq_cmd->running())
    {
        mpl::warn(log_category, "Not running");
        start_dnsmasq();
    }
}

namespace
{
std::string dnsmasq_failure_msg(std::string err_base, const mp::ProcessState& state)
{
    if (auto err_detail = state.failure_message(); !err_detail.isEmpty())
        err_base += fmt::format(": {}", err_detail);

    return err_base;
}

std::string dnsmasq_failure_msg(const mp::ProcessState& state)
{
    auto err_msg = dnsmasq_failure_msg("dnsmasq died", state);
    if (state.exit_code == 2)
        err_msg += ". Ensure nothing is using port 53.";

    return err_msg;
}
} // namespace

void mp::DNSMasqServer::start_dnsmasq()
{
    mpl::debug(log_category, "Starting dnsmasq");

    finish_connection =
        QObject::connect(dnsmasq_cmd.get(), &mp::Process::finished, [](const ProcessState& state) {
            mpl::log_message(mpl::Level::error, "dnsmasq", dnsmasq_failure_msg(state));
        });

    dnsmasq_cmd->start();
    if (!dnsmasq_cmd->wait_for_started())
    {
        auto err_msg =
            dnsmasq_failure_msg("Multipass dnsmasq failed to start", dnsmasq_cmd->process_state());

        dnsmasq_cmd->kill();
        throw std::runtime_error(err_msg);
    }

    if (dnsmasq_cmd->wait_for_finished(
            immediate_wait)) // detect immediate failures (in the first few milliseconds)
        throw std::runtime_error{dnsmasq_failure_msg(dnsmasq_cmd->process_state())};
}

mp::DNSMasqServer::UPtr mp::DNSMasqServerFactory::make_dnsmasq_server(
    const mp::Path& network_dir,
    const BridgeSubnetList& subnets) const
{
    return std::make_unique<mp::DNSMasqServer>(network_dir, subnets);
}
