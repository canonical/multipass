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

#include <multipass/telemetry/telemetry_service.h>

#include <multipass/logging/log.h>

#include <stdexcept>
#include <utility>

namespace multipass
{

TelemetryService::TelemetryService(std::unique_ptr<TelemetryConsentStore> store)
    : store{std::move(store)}
{
}

std::optional<bool> TelemetryService::get_consent() const
{
    return store->get();
}

void TelemetryService::set_consent(bool consent) const
{
    store->set(consent);
}

std::string TelemetryService::preview() const
{
    return "<this is a preview of usage data that we will be sent to Canonical>";
}

} // namespace multipass
