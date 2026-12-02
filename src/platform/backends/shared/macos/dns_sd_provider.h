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

#include <multipass/dns_provider.h>

#include <dispatch/dispatch.h>
#include <dns_sd.h>

#include <cstdint>
#include <functional>
#include <map>
#include <string>
#include <vector>

namespace multipass::backend
{
/**
 * Publishes hosts as multicast DNS records on the loopback interface, through mDNSResponder
 * (DNS-SD).
 *
 * mDNSResponder only answers with such records under ".local". As with any ".local" name, looking
 * up one that is not published takes a few seconds to fail.
 *
 * If the connection is lost (e.g. mDNSResponder restarts), it is restored with every record,
 * retrying every few seconds while started.
 */
class DnsSdProvider final : public DnsProvider
{
public:
    DnsSdProvider();
    ~DnsSdProvider() override;

    void start(const std::string& domain) override;
    void teardown() noexcept override;
    void set_host(const std::string& host, const std::vector<IPAddress>& addresses) override;
    void remove_host(const std::string& host) override;

private:
    // Runs `task` on the queue, waiting for it and rethrowing what it throws.
    void on_queue(const std::function<void()>& task);

    void connect();
    void disconnect() noexcept;

    void restore() noexcept;
    void schedule_retry() noexcept;
    void cancel_retry() noexcept;
    void publish_all() noexcept;
    void publish(const std::string& host);
    void unpublish(const std::string& host) noexcept;
    static void on_registered(DNSServiceRef,
                              DNSRecordRef record,
                              DNSServiceFlags,
                              DNSServiceErrorType error,
                              void* context);

    const dispatch_queue_t queue;
    std::string dns_zone; // empty unless started
    DNSServiceRef connection = nullptr;
    // Identifies the current connection for the tasks queued about it, as a new connection may
    // reuse the address of a released one.
    std::uint64_t connection_generation = 0;
    std::uint32_t loopback_index = 0;
    dispatch_source_t retry_timer = nullptr;
    std::map<std::string, std::vector<IPAddress>> hosts;
    std::map<std::string, std::vector<DNSRecordRef>> records;
};
} // namespace multipass::backend
