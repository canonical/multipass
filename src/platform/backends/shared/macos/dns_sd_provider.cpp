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

#include "dns_sd_provider.h"

#include <multipass/logging/log.h>
#include <network/dns_message.h>

#include <fmt/format.h>
#include <fmt/ranges.h>

#include <ifaddrs.h>
#include <net/if.h>
#include <netinet/in.h>

#include <algorithm>
#include <cerrno>
#include <cstring>
#include <exception>
#include <memory>
#include <ranges>
#include <stdexcept>
#include <string_view>
#include <utility>

namespace mp = multipass;
namespace mpl = multipass::logging;

namespace
{
constexpr auto category = "dns";
constexpr std::uint32_t ttl = 30; // in seconds; short, as addresses change
constexpr auto retry_delay_s = 5;

bool is_connection_lost(DNSServiceErrorType error)
{
    return error == kDNSServiceErr_ServiceNotRunning || error == kDNSServiceErr_DefunctConnection;
}

// The VM network bridge that `address` is on. Records are published there, as clients connecting by
// name with Network.framework (e.g. ssh) go through the interface that answered.
std::uint32_t interface_for(const mp::IPAddress& address)
{
    ifaddrs* raw = nullptr;
    if (getifaddrs(&raw) != 0)
        throw std::runtime_error{
            fmt::format("Cannot list the network interfaces: {}", std::strerror(errno))};
    const std::unique_ptr<ifaddrs, decltype(&freeifaddrs)> interfaces{raw, &freeifaddrs};

    const auto target = address.as_uint32();
    for (auto* it = interfaces.get(); it; it = it->ifa_next)
    {
        // Only bridges: others, like Wi-Fi, would carry the names to the rest of the network.
        if (!it->ifa_addr || !it->ifa_netmask || it->ifa_addr->sa_family != AF_INET ||
            !(it->ifa_flags & IFF_UP) || !std::string_view{it->ifa_name}.starts_with("bridge"))
            continue;

        const auto ip = ntohl(reinterpret_cast<const sockaddr_in*>(it->ifa_addr)->sin_addr.s_addr);
        const auto mask = ntohl(
            reinterpret_cast<const sockaddr_in*>(it->ifa_netmask)->sin_addr.s_addr);
        if ((ip & mask) == (target & mask))
            if (const auto index = if_nametoindex(it->ifa_name))
                return index;
    }

    throw std::runtime_error{fmt::format("{} is on no VM network bridge", address.as_string())};
}

// Runs a heap-allocated task from libdispatch, which takes plain functions.
void run_task(void* context) noexcept
{
    const std::unique_ptr<std::function<void()>> task{static_cast<std::function<void()>*>(context)};
    (*task)();
}
} // namespace

mp::backend::DnsSdProvider::DnsSdProvider()
    : queue{dispatch_queue_create("com.canonical.multipass.dns", DISPATCH_QUEUE_SERIAL)}
{
}

mp::backend::DnsSdProvider::~DnsSdProvider()
{
    teardown();

    // A callback that ran during teardown may have queued a task behind it: let it run (it finds
    // the connection gone) while the provider is still here.
    dispatch_sync_f(queue, nullptr, [](void*) noexcept {});
    dispatch_release(queue);
}

void mp::backend::DnsSdProvider::on_queue(const std::function<void()>& task)
{
    // Exceptions must not unwind through libdispatch.
    std::pair<const std::function<void()>*, std::exception_ptr> context{&task, nullptr};
    dispatch_sync_f(queue, &context, [](void* p) noexcept {
        auto& [task, error] = *static_cast<decltype(context)*>(p);
        try
        {
            (*task)();
        }
        catch (...)
        {
            error = std::current_exception();
        }
    });

    if (context.second)
        std::rethrow_exception(context.second);
}

void mp::backend::DnsSdProvider::start(const std::string& domain)
{
    const auto new_dns_zone = dns::normalize_name(domain);
    if (new_dns_zone.empty())
        throw std::invalid_argument{fmt::format("Invalid DNS domain: \"{}\"", domain)};
    if (new_dns_zone != "local" && !new_dns_zone.ends_with(".local"))
        throw std::invalid_argument{fmt::format(
            "Invalid DNS domain: \"{}\": macOS only resolves instances under \".local\"",
            domain)};

    on_queue([this, &new_dns_zone] {
        cancel_retry();
        disconnect();
        dns_zone.clear();

        connect(); // leaves nothing behind if it throws
        dns_zone = new_dns_zone;
        publish_all();
    });

    mpl::info(category, "Instances resolve as <name>.{}", new_dns_zone);
}

void mp::backend::DnsSdProvider::teardown() noexcept
{
    on_queue([this] {
        cancel_retry();
        disconnect();
        dns_zone.clear();
    });
}

void mp::backend::DnsSdProvider::set_host(const std::string& host,
                                          const std::vector<IPAddress>& addresses)
{
    auto name = dns::normalize_name(host);
    mpl::debug(category,
               "{} resolves to {}",
               name,
               fmt::join(addresses | std::views::transform(&IPAddress::as_string), ", "));

    on_queue([this, &name, &addresses] {
        hosts.insert_or_assign(name, addresses);
        if (connection) // or else, restoring it publishes every host
            publish(name);
    });
}

void mp::backend::DnsSdProvider::remove_host(const std::string& host)
{
    const auto name = dns::normalize_name(host);

    on_queue([this, &name] {
        hosts.erase(name);
        unpublish(name);
    });
}

void mp::backend::DnsSdProvider::connect()
{
    DNSServiceRef new_connection = nullptr;
    if (const auto error = DNSServiceCreateConnection(&new_connection);
        error != kDNSServiceErr_NoError)
        throw std::runtime_error{
            fmt::format("Cannot connect to mDNSResponder (DNS-SD error {})", error)};

    if (const auto error = DNSServiceSetDispatchQueue(new_connection, queue);
        error != kDNSServiceErr_NoError)
    {
        DNSServiceRefDeallocate(new_connection);
        throw std::runtime_error{
            fmt::format("Cannot listen to mDNSResponder (DNS-SD error {})", error)};
    }

    connection = new_connection;
}

void mp::backend::DnsSdProvider::disconnect() noexcept
{
    if (connection)
    {
        DNSServiceRefDeallocate(connection); // unpublishes every record
        ++connection_generation;
    }
    connection = nullptr;
    records.clear();
}

void mp::backend::DnsSdProvider::restore() noexcept
{
    if (dns_zone.empty() || connection)
        return;

    try
    {
        connect();
    }
    catch (const std::exception& e)
    {
        mpl::warn(category, "Instances will not resolve by name until reconnected: {}", e.what());
        schedule_retry();
        return;
    }

    mpl::info(category, "Reconnected to mDNSResponder");
    publish_all();
}

void mp::backend::DnsSdProvider::schedule_retry() noexcept
{
    if (retry_timer || dns_zone.empty())
        return;

    retry_timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, queue);
    dispatch_source_set_timer(retry_timer,
                              dispatch_time(DISPATCH_TIME_NOW, retry_delay_s * NSEC_PER_SEC),
                              DISPATCH_TIME_FOREVER, // once
                              NSEC_PER_SEC / 10);
    dispatch_set_context(retry_timer, this);
    dispatch_source_set_event_handler_f(retry_timer, [](void* context) noexcept {
        auto& self = *static_cast<DnsSdProvider*>(context);
        self.cancel_retry();
        self.restore();
    });
    dispatch_resume(retry_timer);
}

void mp::backend::DnsSdProvider::cancel_retry() noexcept
{
    // On the queue, so the timer's handler is not running (unless this is it), and never will.
    if (retry_timer)
    {
        dispatch_source_cancel(retry_timer);
        dispatch_release(retry_timer);
        retry_timer = nullptr;
    }
}

void mp::backend::DnsSdProvider::publish_all() noexcept
{
    for (const auto& host : hosts | std::views::keys)
    {
        if (!connection)
            break; // lost, and to be restored with every host

        try
        {
            publish(host);
        }
        catch (const std::exception& e)
        {
            mpl::warn(category, "{} will not resolve by name: {}", host, e.what());
        }
    }
}

void mp::backend::DnsSdProvider::publish(const std::string& host)
{
    unpublish(host);

    const auto full_name = fmt::format("{}.{}", host, dns_zone);
    for (const auto& address : hosts.at(host))
    {
        DNSRecordRef record = nullptr;
        const auto error = DNSServiceRegisterRecord(connection,
                                                    &record,
                                                    kDNSServiceFlagsUnique,
                                                    interface_for(address),
                                                    full_name.c_str(),
                                                    kDNSServiceType_A,
                                                    kDNSServiceClass_IN,
                                                    address.octets.size(),
                                                    address.octets.data(),
                                                    ttl,
                                                    &DnsSdProvider::on_registered,
                                                    this);
        if (error == kDNSServiceErr_NoError)
        {
            records[host].push_back(record);
            continue;
        }

        // A connection with no records gets no callback when lost: this may be the first sign.
        if (is_connection_lost(error))
        {
            mpl::warn(category, "Lost the connection to mDNSResponder, reconnecting shortly");
            disconnect();
            schedule_retry();
            return;
        }

        throw std::runtime_error{
            fmt::format("Cannot publish {} (DNS-SD error {})", full_name, error)};
    }
}

void mp::backend::DnsSdProvider::unpublish(const std::string& host) noexcept
{
    if (const auto it = records.find(host); it != records.end())
    {
        for (const auto record : it->second)
            DNSServiceRemoveRecord(connection, record, 0);
        records.erase(it);
    }
}

void mp::backend::DnsSdProvider::on_registered(DNSServiceRef,
                                               DNSRecordRef record,
                                               DNSServiceFlags,
                                               DNSServiceErrorType error,
                                               void* context)
{
    if (error == kDNSServiceErr_NoError)
        return;

    auto& self = *static_cast<DnsSdProvider*>(context);
    if (!is_connection_lost(error))
    {
        // E.g. another process publishes the same name.
        const auto it = std::ranges::find_if(self.records, [record](const auto& entry) {
            return std::ranges::contains(entry.second, record);
        });
        mpl::warn(category,
                  "{} will not resolve by name: mDNSResponder rejected it (DNS-SD error {})",
                  it == self.records.end() ? "An instance" : it->first,
                  error);
        return;
    }

    // Every record on the connection reports its loss: reconnect once, after they all have, as the
    // connection must not be released while it calls back. The provider outlives the task, as its
    // destructor drains the queue.
    dispatch_async_f(self.queue,
                     new std::function<void()>{[&self, generation = self.connection_generation] {
                         if (self.connection_generation != generation)
                             return; // already replaced or released
                         mpl::warn(category, "Lost the connection to mDNSResponder, reconnecting");
                         self.disconnect();
                         self.restore();
                     }},
                     run_task);
}
