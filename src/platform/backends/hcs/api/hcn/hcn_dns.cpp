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

#include <hcs/api/hcn/hcn_dns.h>

#include <multipass/json_utils.h>

#include <shared/windows/wchar_conversion.h>

#include <boost/json.hpp>

#include <type_traits>

using namespace multipass::hyperv;
using namespace multipass::hyperv::hcn;

HcnDns multipass::hyperv::hcn::tag_invoke(const boost::json::value_to_tag<HcnDns>&,
                                          const boost::json::value& json)
{
    using string_list = std::vector<std::string>;

    return {lookup_or<std::string>(json, "Domain", ""),
            lookup_or<string_list>(json, "Search", {}),
            lookup_or<string_list>(json, "ServerList", {}),
            lookup_or<string_list>(json, "Options", {})};
}

void multipass::hyperv::hcn::tag_invoke(const boost::json::value_from_tag&,
                                        boost::json::value& json,
                                        const HcnDns& dns)
{
    json = {{"Domain", dns.domain},
            {"Search", boost::json::value_from(dns.search)},
            {"ServerList", boost::json::value_from(dns.server_list)},
            {"Options", boost::json::value_from(dns.options)}};
}

template <typename Char>
template <typename FormatContext>
auto fmt::formatter<HcnDns, Char>::format(const HcnDns& dns, FormatContext& ctx) const
    -> FormatContext::iterator
{
    const auto json = multipass::pretty_print(boost::json::value_from(dns),
                                              {.trailing_newline = false});
    if constexpr (std::is_same_v<Char, wchar_t>)
        return formatter<basic_string_view<Char>, Char>::format(multipass::utf8_to_wchar(json),
                                                                ctx);
    else
        return formatter<basic_string_view<Char>, Char>::format(json, ctx);
}

template auto fmt::formatter<HcnDns, char>::format<fmt::format_context>(const HcnDns&,
                                                                        fmt::format_context&) const
    -> fmt::format_context::iterator;

template auto fmt::formatter<HcnDns, wchar_t>::format<fmt::wformat_context>(
    const HcnDns&,
    fmt::wformat_context&) const -> fmt::wformat_context::iterator;
