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

#include "mock_telemetry_consent_store.h"

#include <multipass/telemetry/telemetry_service.h>

#include <gmock/gmock.h>

#include <memory>

namespace multipass::test
{

struct MockTelemetryService : public TelemetryService
{
    MockTelemetryService()
        : TelemetryService{std::make_unique<::testing::NiceMock<MockTelemetryConsentStore>>()}
    {
    }

    MOCK_METHOD(std::optional<bool>, get_consent, (), (const, override));
    MOCK_METHOD(void, set_consent, (bool), (const, override));
    MOCK_METHOD(std::string, preview, (), (const, override));
};

} // namespace multipass::test
