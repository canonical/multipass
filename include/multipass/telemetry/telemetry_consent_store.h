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

#include <multipass/disabled_copy_move.h>

#include <optional>

namespace multipass
{

class TelemetryConsentStore : private DisabledCopyMove
{
public:
    virtual ~TelemetryConsentStore() = default;

    virtual std::optional<bool> get() const = 0;
    virtual void set(bool consent) = 0;

protected:
    TelemetryConsentStore() = default;
};

} // namespace multipass
