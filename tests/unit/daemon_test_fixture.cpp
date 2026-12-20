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

// This header contains premock code so it must be included first.
#include "daemon_test_fixture.h"

#include "common.h"
#include "file_operations.h"
#include "mock_cert_provider.h"
#include "mock_daemon_rpc_context.h"
#include "mock_dns_provider.h"
#include "mock_server_reader_writer.h"
#include "mock_standard_paths.h"
#include "mock_virtual_machine_factory.h"
#include "stub_availability_zone_manager.h"
#include "stub_cert_store.h"
#include "stub_image_host.h"
#include "stub_logger.h"
#include "stub_ssh_key_provider.h"
#include "stub_terminal.h"
#include "stub_virtual_machine_factory.h"
#include "stub_vm_image_vault.h"

#include <src/client/cli/client.h>
#include <src/platform/update/disabled_update_prompt.h>

#include <multipass/auto_join_thread.h>
#include <multipass/cli/argparser.h>
#include <multipass/cli/client_common.h>
#include <multipass/cli/command.h>
#include <multipass/daemon_rpc_context.h>

#include <chrono>

#include <QCoreApplication>

namespace mp = multipass;
namespace mpt = multipass::test;

using namespace testing;

namespace
{
class TestCreate final : public multipass::cmd::Command
{
public:
    using Command::Command;
    multipass::ReturnCodeVariant run(multipass::ArgParser* parser) override
    {
        auto on_success = [](multipass::CreateReply& /*reply*/) -> mp::ReturnCodeVariant {
            return multipass::ReturnCode::Ok;
        };
        auto on_failure = [this](grpc::Status& status) -> mp::ReturnCodeVariant {
            multipass::CreateError create_error;
            create_error.ParseFromString(status.error_details());
            const auto errors = create_error.error_codes();

            cerr << "failed: " << status.error_message();
            if (errors.size() == 1)
            {
                const auto& error = errors[0];
                if (error == multipass::CreateError::INVALID_DISK_SIZE)
                    cerr << "disk";
                else if (error == multipass::CreateError::INVALID_MEM_SIZE)
                    cerr << "memory";
                else
                    cerr << "?";
            }

            return multipass::ReturnCode::CommandFail;
        };

        auto streaming_callback =
            [this](mp::CreateReply& reply,
                   grpc::ClientReaderWriterInterface<mp::CreateRequest, mp::CreateReply>*) {
                cout << reply.create_message() << std::endl;
            };

        auto ret = parse_args(parser);
        return ret == multipass::ParseCode::Ok ? dispatch(&mp::Rpc::StubInterface::create,
                                                          request,
                                                          on_success,
                                                          on_failure,
                                                          streaming_callback)
                                               : parser->returnCodeFrom(ret);
    }

    std::string name() const override
    {
        return "test_create";
    }

    QString short_help() const override
    {
        return {};
    }

    QString description() const override
    {
        return {};
    }

private:
    multipass::ParseCode parse_args(multipass::ArgParser* parser)
    {
        parser->addPositionalArgument("image", "", "");
        QCommandLineOption diskOption("disk", "", "disk", "");
        QCommandLineOption memOption("memory", "", "memory", "");
        parser->addOptions({diskOption, memOption});

        auto status = parser->commandParse(this);
        if (status == multipass::ParseCode::Ok)
        {
            if (!parser->positionalArguments().isEmpty())
                request.set_image(parser->positionalArguments().first().toStdString());

            if (parser->isSet(memOption))
                request.set_mem_size(parser->value(memOption).toStdString());

            if (parser->isSet(diskOption))
                request.set_disk_space(parser->value(diskOption).toStdString());
        }

        return status;
    }

    multipass::CreateRequest request;
};

class TestGet final : public mp::cmd::Command
{
public:
    using Command::Command;
    mp::ReturnCodeVariant run(mp::ArgParser* parser) override
    {
        std::string val;
        auto on_success = [&val](mp::GetReply& reply) -> mp::ReturnCodeVariant {
            val = reply.value();
            return mp::ReturnCode::Ok;
        };

        auto on_failure = [this](grpc::Status& status) -> mp::ReturnCodeVariant {
            return mp::cmd::standard_failure_handler_for(name(), cerr, status);
        };

        if (auto parse_result = parse_args(parser); parse_result == mp::ParseCode::Ok)
        {
            auto ret = dispatch(&mp::Rpc::StubInterface::get, request, on_success, on_failure);
            cout << fmt::format("{}={}", request.key(), val);
            return ret;
        }
        else
            return parser->returnCodeFrom(parse_result);
    }

    std::string name() const override
    {
        return "test_get";
    }

    QString short_help() const override
    {
        return {};
    }

    QString description() const override
    {
        return {};
    }

private:
    mp::ParseCode parse_args(mp::ArgParser* parser)
    {
        parser->addPositionalArgument("key", "key of the setting to get");

        auto status = parser->commandParse(this);
        if (status == multipass::ParseCode::Ok)
        {
            const auto args = parser->positionalArguments();
            if (args.count() == 1)
                request.set_key(args.at(0).toStdString());
            else
                status = mp::ParseCode::CommandLineError;
        }

        return status;
    }

    mp::GetRequest request;
};

class TestSet final : public mp::cmd::Command
{
public:
    using Command::Command;

    mp::ReturnCodeVariant run(mp::ArgParser* parser) override
    {
        auto on_success = [](mp::SetReply&) -> mp::ReturnCodeVariant { return mp::ReturnCode::Ok; };
        auto on_failure = [this](grpc::Status& status) -> mp::ReturnCodeVariant {
            return mp::cmd::standard_failure_handler_for(name(), cerr, status);
        };

        if (auto parse_result = parse_args(parser); parse_result == mp::ParseCode::Ok)
            return dispatch(&mp::Rpc::StubInterface::set, request, on_success, on_failure);
        else
            return parser->returnCodeFrom(parse_result);
    }

    std::string name() const override
    {
        return "test_set";
    }

    QString short_help() const override
    {
        return {};
    }

    QString description() const override
    {
        return {};
    }

private:
    mp::ParseCode parse_args(mp::ArgParser* parser)
    {
        parser->addPositionalArgument("key", "setting key");
        parser->addPositionalArgument("val", "setting value");

        auto status = parser->commandParse(this);
        if (status == mp::ParseCode::Ok)
        {
            const auto& args = parser->positionalArguments();
            if (args.count() == 2)
            {
                request.set_key(args.at(0).toStdString());
                request.set_val(args.at(1).toStdString());
            }
            else
                status = mp::ParseCode::CommandLineError;
        }

        return status;
    }

    mp::SetRequest request;
};

class TestKeys final : public mp::cmd::Command
{
public:
    using Command::Command;

    mp::ReturnCodeVariant run(mp::ArgParser* parser) override
    {
        auto on_success = [](mp::KeysReply&) -> mp::ReturnCodeVariant {
            return mp::ReturnCode::Ok;
        };
        auto on_failure = [this](grpc::Status& status) -> mp::ReturnCodeVariant {
            return mp::cmd::standard_failure_handler_for(name(), cerr, status);
        };

        if (auto parse_result = parse_args(parser); parse_result == mp::ParseCode::Ok)
            return dispatch(&mp::Rpc::StubInterface::keys, request, on_success, on_failure);
        else
            return parser->returnCodeFrom(parse_result);
    }

    std::string name() const override
    {
        return "test_keys";
    }

    QString short_help() const override
    {
        return {};
    }

    QString description() const override
    {
        return {};
    }

private:
    mp::ParseCode parse_args(mp::ArgParser* parser)
    {
        return parser->commandParse(this) == mp::ParseCode::Ok ? mp::ParseCode::Ok
                                                               : mp::ParseCode::CommandLineError;
    }

    mp::KeysRequest request;
};

class TestClient : public multipass::Client
{
public:
    explicit TestClient(multipass::ClientConfig& context) : multipass::Client{context}
    {
        add_command<TestCreate>();
        add_command<TestKeys>();
        add_command<TestGet>();
        add_command<TestSet>();
        sort_commands();
    }
};

} // namespace

mpt::DaemonTestFixture::DaemonTestFixture()
{
    auto az_manager = std::make_unique<StubAvailabilityZoneManager>();

    config_builder.server_address = server_address;
    config_builder.cache_directory = cache_dir.path();
    config_builder.data_directory = data_dir.path();
    config_builder.vault = std::make_unique<StubVMImageVault>();
    config_builder.factory = std::make_unique<StubVirtualMachineFactory>(*az_manager);
    config_builder.az_manager = std::move(az_manager);
    config_builder.image_hosts.push_back(std::make_unique<StubVMImageHost>());
    config_builder.ssh_key_provider = std::make_unique<StubSSHKeyProvider>();
    config_builder.cert_provider = std::make_unique<NiceMock<MockCertProvider>>();
    config_builder.client_cert_store = std::make_unique<StubCertStore>();
    config_builder.logger = std::make_unique<StubLogger>();
    config_builder.update_prompt = std::make_unique<DisabledUpdatePrompt>();
    config_builder.dns_provider = std::make_unique<NiceMock<MockDnsProvider>>();
}

void mpt::DaemonTestFixture::SetUp()
{
    EXPECT_CALL(MockStandardPaths::mock_instance(), locate(_, _, _))
        .Times(AnyNumber()); // needed to allow general calls once we have added the specific
                             // expectation below
    EXPECT_CALL(MockStandardPaths::mock_instance(),
                locate(_, match_qstring(EndsWith("settings.json")), _))
        .Times(AnyNumber())
        .WillRepeatedly(Return(
            "")); /* Avoid writing to Windows Terminal settings. We use an "expectation" so that
                     it gets reset at the end of each test (by VerifyAndClearExpectations) */
}

mpt::MockVirtualMachineFactory* mpt::DaemonTestFixture::use_a_mock_vm_factory()
{
    auto mock_factory = std::make_unique<NiceMock<MockVirtualMachineFactory>>();
    auto mock_factory_ptr = mock_factory.get();

    ON_CALL(*mock_factory_ptr, create_virtual_machine).WillByDefault([](auto&&...) {
        return std::make_unique<StubVirtualMachine>();
    });

    ON_CALL(*mock_factory_ptr, prepare_source_image(_)).WillByDefault(ReturnArg<0>());

    ON_CALL(*mock_factory_ptr, virtual_size_for(_)).WillByDefault(Return(mp::MemorySize{}));

    ON_CALL(*mock_factory_ptr, get_backend_version_string()).WillByDefault(Return("mock-1234"));

    ON_CALL(*mock_factory_ptr, get_instance_directory(_))
        .WillByDefault(Return(instance_dir.path()));

    ON_CALL(*mock_factory_ptr, supports_availability_zones()).WillByDefault(Return(true));

    ON_CALL(*mock_factory_ptr, networks())
        .WillByDefault(Return(std::vector<NetworkInterfaceInfo>{
            {.id = "eth0", .type = "ethernet", .description = "wired adapter"},
            {.id = "wlan0", .type = "wi-fi", .description = "wireless adapter"}}));

    config_builder.factory = std::move(mock_factory);
    return mock_factory_ptr;
}

void mpt::DaemonTestFixture::send_command(const std::vector<std::string>& command,
                                          std::ostream& cout,
                                          std::ostream& cerr,
                                          std::istream& cin)
{
    send_commands({command}, cout, cerr, cin);
}

// "commands" is a vector of commands that includes necessary positional arguments, ie,
// "start foo"
void mpt::DaemonTestFixture::send_commands(std::vector<std::vector<std::string>> commands,
                                           std::ostream& cout,
                                           std::ostream& cerr,
                                           std::istream& cin)
{
    // Commands need to be sent from a thread different from that the QEventLoop is on.
    // Event loop is started/stopped to ensure all signals are delivered
    AutoJoinThread t([this, &commands, &cout, &cerr, &cin] {
        StubTerminal term(cout, cerr, cin);

        std::unique_ptr<CertProvider> cert_provider;
        cert_provider = std::make_unique<NiceMock<MockCertProvider>>();

        ClientConfig client_config{.server_address = server_address,
                                   .cert_provider = std::move(cert_provider),
                                   .term = &term};
        TestClient client{client_config};
        for (const auto& command : commands)
        {
            QStringList args = QStringList() << "multipass_cpp_test";

            for (const auto& arg : command)
            {
                args << QString::fromStdString(arg);
            }
            client.run(args);
        }

        // Commands not using RPC do not block in the "t" thread. This means that there will be a
        // deadlock if loop.exec() is called after loop.quit(). The following check avoids this
        // scenario, by making the thread sleep until the loop is running.
        while (!loop.isRunning())
            std::this_thread::sleep_for(std::chrono::milliseconds(10));

        loop.quit();
    });
    loop.exec();
}

int mpt::DaemonTestFixture::total_lines_of_output(std::stringstream& output)
{
    int count{0};
    std::string line;

    while (std::getline(output, line))
    {
        count++;
    }

    return count;
}

std::string mpt::DaemonTestFixture::fake_json_contents(
    const std::string& default_mac,
    const std::vector<mp::NetworkInterface>& extra_ifaces,
    const std::unordered_map<std::string, mp::VMMount>& mounts)
{

    multipass::test::fake_vm_properties vm_properties{};
    vm_properties.default_mac = default_mac;
    vm_properties.extra_ifaces = extra_ifaces;
    vm_properties.mounts = mounts;
    return fake_json_contents(vm_properties);
}

std::string mpt::DaemonTestFixture::fake_json_contents(const fake_vm_properties& vm_properties)
{
    QString contents(QString::fromStdString(fmt::format("{{\n"
                                                        "    \"{}\": {{\n"
                                                        "        \"deleted\": {},\n"
                                                        "        \"disk_space\": \"5368709120\",\n"
                                                        "        \"extra_interfaces\": [\n",
                                                        vm_properties.name,
                                                        vm_properties.deleted)));

    QStringList array_elements;
    for (auto extra_interface : vm_properties.extra_ifaces)
    {
        array_elements += QString::fromStdString(
            fmt::format("            {{\n"
                        "                \"auto_mode\": {},\n"
                        "                \"id\": \"{}\",\n"
                        "                \"mac_address\": \"{}\"\n"
                        "            }}\n",
                        extra_interface.auto_mode,
                        extra_interface.id,
                        extra_interface.mac_address));
    }
    contents += array_elements.join(',');

    contents += QString::fromStdString(
        fmt::format("        ],\n"
                    "        \"mac_addr\": \"{}\",\n"
                    "        \"mem_size\": \"1073741824\",\n"
                    "        \"metadata\": {{\n"
                    "            \"arguments\": [\n"
                    "                \"many\",\n"
                    "                \"arguments\"\n"
                    "            ],\n"
                    "            \"machine_type\": \"dmc-de-lorean\"\n"
                    "        }},\n"
                    "        \"mounts\": [\n",
                    vm_properties.default_mac));

    QStringList mount_array_elements;
    for (const auto& mount_pair : vm_properties.mounts)
    {
        const auto& mountpoint = mount_pair.first;
        const auto& mount = mount_pair.second;

        QString mount_element;

        mount_element += QString::fromStdString(fmt::format("            {{\n"
                                                            "                \"gid_mappings\": ["));

        QStringList gid_array_elements;
        for (const auto& gid_pair : mount.get_gid_mappings())
        {
            gid_array_elements += QString::fromStdString(
                fmt::format("\n                    {{\n"
                            "                        \"host_gid\": {},\n"
                            "                        \"instance_gid\": {}\n"
                            "                    }}",
                            gid_pair.first,
                            gid_pair.second));
        }
        mount_element += gid_array_elements.join(',');

        mount_element += QString::fromStdString(
            fmt::format("\n                ],\n"
                        "                \"source_path\": {:?},\n"
                        "                \"target_path\": {:?},\n",
                        mount.get_source_path(),
                        mountpoint));
        mount_element += QString::fromStdString(fmt::format("                \"mount_type\": {},\n"
                                                            "                \"uid_mappings\": [",
                                                            mount.get_mount_type()));

        QStringList uid_array_elements;
        for (const auto& uid_pair : mount.get_uid_mappings())
        {
            uid_array_elements += QString::fromStdString(
                fmt::format("\n                    {{\n"
                            "                        \"host_uid\": {},\n"
                            "                        \"instance_uid\": {}\n"
                            "                    }}",
                            uid_pair.first,
                            uid_pair.second));
        }
        mount_element += uid_array_elements.join(',');

        mount_element += QString::fromStdString(fmt::format("\n                ]\n"
                                                            "            }}"));

        mount_array_elements += mount_element;
    }

    contents += mount_array_elements.join(",\n");

    contents += QString::fromStdString(fmt::format("\n        ],\n"
                                                   "        \"num_cores\": 1,\n"
                                                   "        \"ssh_username\": \"ubuntu\",\n"
                                                   "        \"state\": {}\n"
                                                   "    }}\n"
                                                   "}}",
                                                   fmt::underlying(vm_properties.state)));

    return contents.toStdString();
}

std::pair<std::unique_ptr<mpt::TempDir>, QString> mpt::DaemonTestFixture::plant_instance_json(
    const std::string& contents)
{
    auto temp_dir = std::make_unique<TempDir>();
    QString filename(temp_dir->path() + "/multipassd-vm-instances.json");

    make_file_with_content(filename, contents);

    return {std::move(temp_dir), filename};
}

template <typename R>
bool mpt::DaemonTestFixture::is_ready(std::future<R> const& f) const
{
    static constexpr auto poll_interval = std::chrono::milliseconds{50};
    static constexpr auto process_interval = std::chrono::milliseconds{100};

    // 5 seconds should be plenty of time for the work to be complete
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds{5};
    do
    {
        QCoreApplication::processEvents(QEventLoop::AllEvents, process_interval);

        if (f.wait_for(poll_interval) == std::future_status::ready)
            return true;
    } while (std::chrono::steady_clock::now() < deadline);

    return f.wait_for(std::chrono::seconds{0}) == std::future_status::ready;
}

template <typename DaemonSlotPtr, typename Request, typename Server>
grpc::Status mpt::DaemonTestFixture::call_daemon_slot(Daemon& daemon,
                                                      DaemonSlotPtr slot,
                                                      const Request& request,
                                                      Server&& server) const
{
    std::promise<grpc::Status> status_promise;
    auto status_future = status_promise.get_future();

    NiceMock<mpt::MockDaemonRpcContext> ctx;
    ON_CALL(ctx, set_value).WillByDefault([&status_promise](grpc::Status status) {
        status_promise.set_value(std::move(status));
    });

    // Queue the daemon slot function call into the event loop
    QMetaObject::invokeMethod(
        &daemon,
        [&daemon, slot, &request, &server, &ctx] { (daemon.*slot)(&request, &server, &ctx); },
        Qt::QueuedConnection);

    // is_ready keeps processing the event loop until the promise is set
    const bool ready = is_ready(status_future);
    EXPECT_TRUE(ready) << "Timed-out waiting for the daemon to finish processing a slot";

    if (!ready)
    {
        // We have to wait for the daemon to finish processing now or later at its destruction.
        // So let's do it now.
        while (!is_ready(status_future))
        {
        }
    }

    // Slots can reply before work they handed to other threads has delivered what it queued for the
    // daemon (e.g. mount reports), so deliver that as the daemon's event loop would
    QCoreApplication::sendPostedEvents(&daemon, QEvent::MetaCall);

    return status_future.get();
}

template bool mpt::DaemonTestFixture::is_ready(std::future<grpc::Status> const&) const;

// Instantiate call_daemon_slot for each slot/mock/ref-qualifier the tests exercise.
// Relies on every RPC message following the <cmd>Reply / <cmd>Request naming convention.
#define MP_INSTANTIATE_CALL_DAEMON_SLOT_(TYPE, SERVER_MOCK, SERVER_MOCK_REF)                       \
    template grpc::Status mpt::DaemonTestFixture::call_daemon_slot(                                \
        mp::Daemon&,                                                                               \
        void (mp::Daemon::*)(                                                                      \
            const mp::TYPE##Request*,                                                              \
            grpc::ServerReaderWriterInterface<mp::TYPE##Reply, mp::TYPE##Request>*,                \
            mp::DaemonRpcContext*),                                                                \
        const mp::TYPE##Request&,                                                                  \
        SERVER_MOCK##Mock<mpt::MockServerReaderWriter<mp::TYPE##Reply, mp::TYPE##Request>>         \
            SERVER_MOCK_REF) const;

#define MP_INSTANTIATE_CALL_DAEMON_SLOTS(TYPE)                                                     \
    MP_INSTANTIATE_CALL_DAEMON_SLOT_(TYPE, Strict, &)                                              \
    MP_INSTANTIATE_CALL_DAEMON_SLOT_(TYPE, Strict, &&)                                             \
    MP_INSTANTIATE_CALL_DAEMON_SLOT_(TYPE, Nice, &)                                                \
    MP_INSTANTIATE_CALL_DAEMON_SLOT_(TYPE, Nice, &&)

MP_INSTANTIATE_CALL_DAEMON_SLOTS(Authenticate)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Clone)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Delete)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Get)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Keys)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Images)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Info)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Launch)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(List)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Mount)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Networks)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Purge)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Recover)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Remotes)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Restart)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Restore)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Set)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Snapshot)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Snapshots)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Start)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Stop)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Suspend)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Umount)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Version)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(Zones)
MP_INSTANTIATE_CALL_DAEMON_SLOTS(ZonesState)

#undef MP_INSTANTIATE_CALL_DAEMON_SLOTS
#undef MP_INSTANTIATE_CALL_DAEMON_SLOT_
