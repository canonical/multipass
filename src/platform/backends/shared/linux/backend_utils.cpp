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

#include "backend_utils.h"
#include "dbus_wrappers.h"
#include "multipass/subnet.h"

#include <multipass/file_ops.h>
#include <multipass/format.h>
#include <multipass/logging/log.h>
#include <multipass/process/basic_process.h>
#include <multipass/top_catch_all.h>
#include <multipass/utils.h>

#include <scope_guard.hpp>

#include <QCoreApplication>
#include <QDBusMetaType>
#include <QString>
#include <QtDBus/QtDBus>

#include <cassert>
#include <chrono>
#include <exception>
#include <mutex>
#include <random>
#include <type_traits>

#include <errno.h>
#include <fcntl.h>
#include <linux/kvm.h>
#include <sys/ioctl.h>
#include <unistd.h>

#include <net/if.h>

namespace mp = multipass;
namespace mpl = multipass::logging;
namespace mpdbus = multipass::backend::dbus;

using VariantMapMap = QMap<QString, QVariantMap>;
using VariantListIPAddress = QList<mp::IPAddress>;

// For DBus
Q_DECLARE_METATYPE(VariantMapMap)
Q_DECLARE_METATYPE(mp::IPAddress);
Q_DECLARE_METATYPE(VariantListIPAddress);

namespace
{
const auto nm_bus_name = QStringLiteral("org.freedesktop.NetworkManager");
const auto nm_root_obj = QStringLiteral("/org/freedesktop/NetworkManager");
const auto nm_root_ifc = QStringLiteral("org.freedesktop.NetworkManager");
const auto nm_settings_obj = QStringLiteral("/org/freedesktop/NetworkManager/Settings");
const auto nm_settings_ifc = QStringLiteral("org.freedesktop.NetworkManager.Settings");
const auto nm_connection_ifc = QStringLiteral("org.freedesktop.NetworkManager.Settings.Connection");
const auto resolve_bus_name = QStringLiteral("org.freedesktop.resolve1");
const auto resolve_mgr_obj = QStringLiteral("/org/freedesktop/resolve1");
const auto resolve_mgr_ifc = QStringLiteral("org.freedesktop.resolve1.Manager");
constexpr auto max_bridge_name_len = 15; // maximum number of characters in a bridge name

const mpdbus::DBusConnection& get_checked_system_bus()
{
    const auto& system_bus = mpdbus::DBusProvider::instance().get_system_bus();
    if (!system_bus.is_connected())
        throw mp::backend::DBusException{"Failed to connect to D-Bus system bus",
                                         system_bus.last_error()};

    return system_bus;
}

std::unique_ptr<mpdbus::DBusInterface> get_checked_interface(const mpdbus::DBusConnection& bus,
                                                             const QString& service,
                                                             const QString& path,
                                                             const QString& interface)
{
    auto ret = bus.get_interface(service, path, interface);

    assert(ret);
    if (!ret->is_valid())
        throw mp::backend::DBusException{"Could not reach remote D-Bus object", ret->last_error()};

    return ret;
}

template <typename T, bool RollingBack = false, typename... Ts>
T checked_dbus_call(mpdbus::DBusInterface& interface, const QString& method_name, Ts&&... params)
{
    static constexpr auto when = RollingBack ? "rolling back" : "creating";
    static constexpr auto error_template =
        "Failed DBus call while {} bridge. (Service: {}; Object: {}; Interface: {}; Method: {})";

    auto reply_msg = interface.call(QDBus::Block,
                                    method_name,
                                    QVariant::fromValue(std::forward<Ts>(params))...);
    QDBusReply<T> reply = reply_msg;

    if (!reply.isValid())
        throw mp::backend::DBusException{fmt::format(error_template,
                                                     when,
                                                     interface.service(),
                                                     interface.path(),
                                                     interface.interface(),
                                                     method_name),
                                         reply.error()};

    if constexpr (!std::is_void_v<T>)
        return reply.value();
}

auto make_connection_settings(const QString& parent_name,
                              const QString& child_name,
                              const QString& interface_name)
{
    VariantMapMap arg1{
        {"connection", {{"type", "bridge"}, {"id", parent_name}, {"autoconnect-slaves", 1}}},
        {"bridge", {{"interface-name", parent_name}}}};
    VariantMapMap arg2{{"connection",
                        {{"id", child_name},
                         {"type", "802-3-ethernet"},
                         {"slave-type", "bridge"},
                         {"master", parent_name},
                         {"interface-name", interface_name},
                         {"autoconnect-priority", 10}}}};

    return std::make_pair(arg1, arg2);
}

auto make_bridge_rollback_guard(std::string_view log_category,
                                const mpdbus::DBusConnection& system_bus,
                                const QDBusObjectPath& parent_path,
                                const QDBusObjectPath& child_path)
{
    auto rollback = [&system_bus, &parent_path, &child_path] {
        for (const auto* obj_path : {&child_path, &parent_path})
        {
            if (auto path = obj_path->path(); !path.isNull())
            {
                auto connection = system_bus.get_interface(nm_bus_name, path, nm_connection_ifc);
                checked_dbus_call<void, /* RollingBack = */ true>(*connection, "Delete");
            }
        }
    };

    return sg::make_scope_guard([rollback, log_category]() noexcept {
        mpl::info(log_category, "Rolling back bridge");
        mp::top_catch_all(log_category, rollback);
    });
}

} // namespace

namespace multipass
{
QDBusArgument& operator<<(QDBusArgument& args, const IPAddress& addr)
{
    args.beginStructure();
    args << AF_INET;
    QByteArray data((char*)addr.octets.data(), addr.octets.size());
    args << data;
    args.endStructure();
    return args;
}

const QDBusArgument& operator>>(const QDBusArgument& args, IPAddress& addr)
{
    int family;
    QByteArray data;
    args.beginStructure();
    args >> family >> data;
    args.endStructure();

    if (data.size() != 4)
        throw std::runtime_error("invalid IP address");
    for (int i = 0; i != 4; i++)
        addr.octets[i] = data[i];

    return args;
}
} // namespace multipass

// @precondition no bridge exists for this interface
// @precondition interface identifies an ethernet device
std::string mp::Backend::create_bridge_with(const std::string& interface)
{
    static constexpr auto log_category_create = "create bridge";
    static constexpr auto log_category_rollback = "rollback bridge";
    static const auto root_path = QDBusObjectPath{"/"};
    static const auto base_name = QStringLiteral("br-");

    static std::once_flag once;
    std::call_once(once, [] { qDBusRegisterMetaType<VariantMapMap>(); });

    const auto& system_bus = get_checked_system_bus();
    auto nm_root = get_checked_interface(system_bus, nm_bus_name, nm_root_obj, nm_root_ifc);
    auto nm_settings =
        get_checked_interface(system_bus, nm_bus_name, nm_settings_obj, nm_settings_ifc);

    auto parent_name = (base_name + interface.c_str()).left(max_bridge_name_len);
    auto child_name = parent_name + "-child";
    mpl::debug(log_category_create, "Creating bridge: {}", parent_name);

    // AddConnection expects the following DBus argument type: a{sa{sv}}
    const auto& [arg1, arg2] =
        make_connection_settings(parent_name, child_name, QString::fromStdString(interface));

    // The rollbacks could be achieved with
    //   `nmcli connection delete <parent_connection> <child_connection>
    QDBusObjectPath parent_path{}, child_path{};
    auto rollback_guard = // rollback unless we succeed
        make_bridge_rollback_guard(log_category_rollback, system_bus, parent_path, child_path);

    /* The following DBus calls are roughly equivalent to:
    ```sh
    nmcli connection add type bridge ifname <br> connection.autoconnect-slaves 1
    nmcli connection add type bridge-slave ifname <if> master <br> \
        connection.autoconnect-priority 10
    nmcli connection up <child_connection>
    ```
    */
    parent_path = checked_dbus_call<QDBusObjectPath>(*nm_settings, "AddConnection", arg1);
    child_path = checked_dbus_call<QDBusObjectPath>(*nm_settings, "AddConnection", arg2);
    checked_dbus_call<QDBusObjectPath>(*nm_root,
                                       "ActivateConnection",
                                       child_path,
                                       root_path,
                                       root_path); /* Inspiration for '/' to signal null `device`
                and `specific-object` derived from nmcli and libnm. See https://bit.ly/3dMA3QB */

    rollback_guard.dismiss(); // we succeeded!

    auto ret = parent_name.toStdString();

    mpl::info(log_category_create,
              "Created bridge: {0}. To revert, run: `nmcli connection delete {0} {1}`",
              ret,
              child_name);

    return ret;
}

void mp::Backend::set_bridge_dns(const QString& bridge_name, const mp::IPAddress& addr)
{
    static std::once_flag once;
    std::call_once(once, [] {
        qDBusRegisterMetaType<IPAddress>();
        qDBusRegisterMetaType<VariantListIPAddress>();
    });

    try
    {
        const auto& system_bus = get_checked_system_bus();
        auto resolve_mgr = get_checked_interface(system_bus,
                                                 resolve_bus_name,
                                                 resolve_mgr_obj,
                                                 resolve_mgr_ifc);

        int ifindex = if_nametoindex(bridge_name.toStdString().c_str());
        VariantListIPAddress addrs;
        addrs.push_back(addr);
        checked_dbus_call<void>(*resolve_mgr, "SetLinkDNS", ifindex, addrs);
    }
    catch (const std::exception& e)
    {
        mpl::error("set link dns", "failed to set DNS: {}", e);
    }
}

void mp::Backend::check_for_kvm_support()
{
    QFile kvm_device{"/dev/kvm"};

    if (!MP_FILEOPS.exists(kvm_device))
    {
        throw std::runtime_error("KVM support is not enabled on this machine.\n"
                                 "Please ensure the following:\n"
                                 "1. The system's CPU supports virtualization.\n"
                                 "2. Virtualization is enabled in the system BIOS.\n"
                                 "3. The KVM kernel modules are loaded.");
    }

    if (!MP_FILEOPS.open(kvm_device, QIODevice::ReadWrite))
    {
        throw std::runtime_error("The KVM device cannot be opened for reading and writing.\n"
                                 "Please ensure the Snap KVM interface is connected by issuing:\n"
                                 "$ snap connect multipass:kvm");
    }
}

void mp::Backend::check_if_kvm_is_in_use()
{
    auto kvm_fd = MP_LINUX_SYSCALLS.open("/dev/kvm", O_RDWR | O_CLOEXEC);
    auto ret = MP_LINUX_SYSCALLS.ioctl(kvm_fd, KVM_CREATE_VM, (unsigned long)0);

    MP_LINUX_SYSCALLS.close(kvm_fd);

    if (ret == -1 && errno == EBUSY)
        throw std::runtime_error(
            "Another virtual machine manager is currently running. Please shut it down before "
            "starting a Multipass instance.");

    MP_LINUX_SYSCALLS.close(ret);
}

mp::backend::DBusException::DBusException(const std::string& detail, const QDBusError& dbus_error)
    : std::runtime_error(fmt::format("{}: {}",
                                     detail,
                                     dbus_error.isValid() ? dbus_error.message() : "unknown cause"))
{
}

int mp::LinuxSysCalls::close(int fd) const
{
    return ::close(fd);
}

int mp::LinuxSysCalls::ioctl(int fd, unsigned long request, unsigned long parameter) const
{
    return ::ioctl(fd, request, parameter);
}

int mp::LinuxSysCalls::open(const char* path, mode_t mode) const
{
    return ::open(path, mode);
}
