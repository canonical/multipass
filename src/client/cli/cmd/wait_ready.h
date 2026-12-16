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

#ifndef MULTIPASS_WAIT_READY_H
#define MULTIPASS_WAIT_READY_H

#include <multipass/cli/command.h>

#include <string>

namespace multipass
{
class CertProvider;
class Formatter;

namespace cmd
{
class WaitReady final : public Command
{
public:
    WaitReady(Rpc::StubInterface& stub,
              Terminal* term,
              const std::string& server_address,
              const CertProvider* retry_cert_provider)
        : Command(stub, term),
          server_address{server_address},
          retry_cert_provider{retry_cert_provider}
    {
    }

    ReturnCodeVariant run(ArgParser* parser) override;

    std::string name() const override;
    QString short_help() const override;
    QString description() const override;

private:
    WaitReadyRequest request;
    std::string server_address;
    // only set when the daemon's root certificate was missing at startup
    const CertProvider* retry_cert_provider;

    ParseCode parse_args(ArgParser* parser);
};
} // namespace cmd
} // namespace multipass
#endif // MULTIPASS_WAIT_READY_H
