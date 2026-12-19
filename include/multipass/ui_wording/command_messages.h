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

#include <fmt/format.h>
#include <string>
#include <string_view>
#include <utility>

namespace multipass
{

template <typename CommandName, typename ErrorMsg>
std::string make_command_failure_error(CommandName&& command,
                                       ErrorMsg&& error_msg,
                                       std::string_view error_details = "")
{
    auto trimmed = error_details.substr(0, error_details.find_last_not_of("\r\n") + 1);
    return fmt::format("{} failed: {}\n{}",
                       std::forward<CommandName>(command),
                       std::forward<ErrorMsg>(error_msg),
                       trimmed.empty() ? "" : fmt::format("{}\n", trimmed));
}

} // namespace multipass
