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

#include "telemetry_consent_store.h"

#include <memory>
#include <optional>
#include <string>

namespace multipass
{

class TelemetryService : private DisabledCopyMove
{
public:
    explicit TelemetryService(std::unique_ptr<TelemetryConsentStore> store);
    virtual ~TelemetryService() = default;

    virtual std::optional<bool> get_consent() const;
    virtual void set_consent(bool consent) const;
    virtual std::string preview() const;

private:
    std::unique_ptr<TelemetryConsentStore> store;
};

} // namespace multipass
