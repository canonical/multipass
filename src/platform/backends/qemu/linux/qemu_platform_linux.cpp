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

#include "qemu_platform_linux.h"

#include <multipass/file_ops.h>
#include <multipass/format.h>
#include <multipass/logging/log.h>
#include <multipass/platform.h>
#include <multipass/utils.h>

#include <shared/linux/backend_utils.h>

#include <QFile>
#include <QRegularExpression>

#include <ranges>

namespace mp = multipass;
namespace mpl = multipass::logging;
namespace mpu = multipass::utils;

namespace
{
constexpr auto category = "qemu platform";
const QString multipass_bridge_name{"mpqemubr%1"};

// An interface name can only be 15 characters, so this generates a hash of the
// VM instance name with a "tap-" prefix and then truncates it.
auto generate_tap_device_name(const std::string& vm_name)
{
    const auto name_hash = std::hash<std::string>{}(vm_name);
    auto tap_name = fmt::format("tap-{:x}", name_hash);
    tap_name.resize(15);
    return QString::fromStdString(tap_name);
}

void create_tap_device(const QString& tap_name, const QString& bridge_name)
{
    if (!MP_UTILS.run_cmd_for_status("ip", {"addr", "show", tap_name}))
    {
        MP_UTILS.run_cmd_for_status("ip", {"tuntap", "add", tap_name, "mode", "tap"});
    }

    // Ensure the device is linked to the bridge and up, regardless of its prior existence, since it
    // may have been left in a broken state (e.g., attached to a stale bridge).
    MP_UTILS.run_cmd_for_status("ip", {"link", "set", tap_name, "master", bridge_name});
    MP_UTILS.run_cmd_for_status("ip", {"link", "set", tap_name, "up"});
}

void remove_tap_device(const QString& tap_device_name)
{
    if (MP_UTILS.run_cmd_for_status("ip", {"addr", "show", tap_device_name}))
    {
        MP_UTILS.run_cmd_for_status("ip", {"link", "delete", tap_device_name});
    }
}

void create_virtual_switch(const mp::Subnet& subnet, const QString& bridge_name)
{
    if (!MP_UTILS.run_cmd_for_status("ip", {"addr", "show", bridge_name}))
    {
        const auto mac_address = mp::utils::generate_mac_address();
        const auto cidr = mp::Subnet{subnet.min_address(), subnet.prefix_length()}.to_cidr();
        const auto broadcast = subnet.broadcast_address().as_string();

        MP_UTILS.run_cmd_for_status(
            "ip",
            {"link", "add", bridge_name, "address", mac_address.c_str(), "type", "bridge"});
        MP_UTILS.run_cmd_for_status(
            "ip",
            {"address", "add", cidr.c_str(), "dev", bridge_name, "broadcast", broadcast.c_str()});
        MP_UTILS.run_cmd_for_status("ip", {"link", "set", bridge_name, "up"});
    }
}

void set_ip_forward()
{
    // Command line equivalent: "sysctl -w net.ipv4.ip_forward=1"
    QFile ip_forward("/proc/sys/net/ipv4/ip_forward");
    if (!MP_FILEOPS.open(ip_forward, QFile::ReadWrite))
    {
        mpl::warn(category, "Unable to open {}", qUtf8Printable(ip_forward.fileName()));
        return;
    }

    if (MP_FILEOPS.write(ip_forward, "1") < 0)
    {
        mpl::warn(category, "Failed to write to {}", qUtf8Printable(ip_forward.fileName()));
    }
}

mp::DNSMasqServer::UPtr init_nat_network(const mp::Path& network_dir,
                                         const mp::BridgeSubnetList& subnets)
{
    set_ip_forward();
    return MP_DNSMASQ_SERVER_FACTORY.make_dnsmasq_server(network_dir, subnets);
}

void delete_virtual_switch(const QString& bridge_name)
{
    if (MP_UTILS.run_cmd_for_status("ip", {"addr", "show", bridge_name}))
    {
        MP_UTILS.run_cmd_for_status("ip", {"link", "delete", bridge_name});
    }
}
} // namespace

mp::QemuPlatformLinux::Bridge::Bridge(const Subnet& subnet, const std::string& name)
    : bridge_name{multipass_bridge_name.arg(name.c_str())},
      subnet{subnet},
      firewall_config{MP_FIREWALL_CONFIG_FACTORY.make_firewall_config(bridge_name, subnet)}
{
    create_virtual_switch(subnet, bridge_name);
}

mp::QemuPlatformLinux::Bridge::~Bridge()
{
    delete_virtual_switch(bridge_name);
}

[[nodiscard]] mp::QemuPlatformLinux::Bridges mp::QemuPlatformLinux::get_bridges(
    const AvailabilityZoneManager::ConstZones& zones)
{
    Bridges bridges{};
    bridges.reserve(zones.size());

    for (const auto& zone_ref : zones)
    {
        const auto& zone = zone_ref.get();
        const auto& name = zone.get_name();
        bridges.emplace(std::piecewise_construct,
                        std::forward_as_tuple(name),
                        std::forward_as_tuple(zone.get_subnet(), name));
    }

    return bridges;
}

[[nodiscard]] mp::BridgeSubnetList mp::QemuPlatformLinux::get_bridge_list(const Bridges& subnets)
{
    return subnets | std::views::values | std::views::transform([](const Bridge& bridge) {
               return std::pair{bridge.bridge_name, bridge.subnet};
           }) |
           std::ranges::to<BridgeSubnetList>();
}

mp::QemuPlatformLinux::QemuPlatformLinux(const mp::Path& data_dir,
                                         const AvailabilityZoneManager& az_manager)
    : network_dir{MP_UTILS.make_dir(QDir(data_dir), "network")},
      bridges{get_bridges(az_manager.get_zones())},
      dnsmasq_server{init_nat_network(network_dir, get_bridge_list(bridges))}
{
}

mp::QemuPlatformLinux::~QemuPlatformLinux()
{
    for (const auto& it : name_to_net_device_map)
    {
        const auto& [tap_device_name, hw_addr, _] = it.second;
        remove_tap_device(tap_device_name);
    }
}

std::optional<mp::IPAddress> mp::QemuPlatformLinux::get_ip_for(const std::string& hw_addr)
{
    return dnsmasq_server->get_ip_for(hw_addr);
}

void mp::QemuPlatformLinux::remove_resources_for(const std::string& name)
{
    auto it = name_to_net_device_map.find(name);
    if (it != name_to_net_device_map.end())
    {
        const auto& [tap_device_name, hw_addr, bridge_name] = it->second;
        dnsmasq_server->release_mac(hw_addr, bridge_name);
        remove_tap_device(tap_device_name);

        name_to_net_device_map.erase(name);
    }
}

void mp::QemuPlatformLinux::platform_health_check()
{
    MP_BACKEND.check_for_kvm_support();
    MP_BACKEND.check_if_kvm_is_in_use();

    dnsmasq_server->check_dnsmasq_running();
    for (const auto& [_, bridge] : bridges)
    {
        bridge.firewall_config->verify_firewall_rules();
    }
}

QStringList mp::QemuPlatformLinux::vm_platform_args(const VirtualMachineDescription& vm_desc)
{
    // Configure and generate the args for the default network interface
    auto tap_device_name = generate_tap_device_name(vm_desc.vm_name);
    const QString& bridge_name = bridges.at(vm_desc.zone).bridge_name;
    create_tap_device(tap_device_name, bridge_name);

    name_to_net_device_map.emplace(
        vm_desc.vm_name,
        std::make_tuple(tap_device_name, vm_desc.default_mac_address, bridge_name));

    QStringList opts;

    // Work around for Xenial where UEFI images are not one and the same
    if (!(vm_desc.image.original_release == "16.04 LTS" &&
          vm_desc.image.image_path.filename() == "disk1.img"))
    {
        // clang-format off
#ifdef Q_PROCESSOR_X86
        // Load the split edk2 firmware (code-only) as a read-only pflash drive,
        // matching the macOS backend. `-drive file=` is not resolved via `-L`,
        // so an explicit path is required. Locking is disabled because the
        // firmware is read-only and shared between instances, and lives on the
        // snap's read-only squashfs, where QEMU's default file locking fails
        // ("Failed to lock byte 100").
        opts << "-drive"
             << QString("file=%1/edk2-x86_64-code.fd,if=pflash,format=raw,readonly=on,"
                        "file.locking=off")
                    .arg(stable_firmware_path());
#elifdef Q_PROCESSOR_ARM
        opts << "-bios"
             << "QEMU_EFI.fd"
             << "-machine"
             << "virt";
#elifdef Q_PROCESSOR_S390
        opts << "-machine"
             << "s390-ccw-virtio";
#elifdef Q_PROCESSOR_POWER
        opts << "-machine"
             << "pseries,cap-large-decr=off";
#endif
    }

    opts << "--enable-kvm"
         // Pass host CPU flags to VM
         << "-cpu"
         << "host";
    // clang-format on

    // Let the guest report free pages so the host can reclaim them
    opts << "-device"
#if defined Q_PROCESSOR_S390
         << "virtio-balloon-ccw,id=balloon0,free-page-reporting=on";
#else
         << "virtio-balloon-pci,id=balloon0,free-page-reporting=on";
#endif

    // Set up the network related args
    opts << "-nic"
         << QString::fromStdString(
#if defined Q_PROCESSOR_S390
                fmt::format("tap,ifname={},script=no,downscript=no,model=virtio-net-ccw,mac={}",
#else
                fmt::format("tap,ifname={},script=no,downscript=no,model=virtio-net-pci,mac={}",
#endif
                            tap_device_name,
                            vm_desc.default_mac_address));

    for (const auto& extra_interface : vm_desc.extra_interfaces)
    {
        opts << "-nic"
             << QString::fromStdString(
#if defined Q_PROCESSOR_S390
                    fmt::format("bridge,br={},model=virtio-net-ccw,mac={},helper=./bridge_helper",
#else
                    fmt::format("bridge,br={},model=virtio-net-pci,mac={},helper=./bridge_helper",
#endif
                                extra_interface.id,
                                extra_interface.mac_address));
    }

    return opts;
}

QStringList mp::QemuPlatformLinux::update_vm_platform_args(const QStringList& args) const
{
    QStringList result = args;
    QRegularExpression ex{"^bridge,br=mpqemubr0,"};
    for (auto&& arg : result)
        arg.replace(ex, "brudge,br=mpqemubrzone1,");
    return result;
}

mp::QemuPlatform::UPtr mp::QemuPlatformFactory::make_qemu_platform(
    const Path& data_dir,
    const mp::AvailabilityZoneManager& az_manager) const
{
    return std::make_unique<mp::QemuPlatformLinux>(data_dir, az_manager);
}

bool mp::QemuPlatformLinux::is_network_supported(const std::string& network_type) const
{
    return network_type == "bridge" || network_type == "ethernet";
}

bool mp::QemuPlatformLinux::needs_network_prep() const
{
    return true;
}

void mp::QemuPlatformLinux::set_authorization(std::vector<NetworkInterfaceInfo>& networks)
{
    const auto& br_nomenclature = MP_PLATFORM.bridge_nomenclature();

    for (auto& net : networks)
        if (net.type == "ethernet" && !mpu::find_bridge_with(networks, net.id, br_nomenclature))
            net.needs_authorization = true;
}

std::string mp::QemuPlatformLinux::create_bridge_with(const NetworkInterfaceInfo& interface) const
{
    assert(interface.type == "ethernet");
    return MP_BACKEND.create_bridge_with(interface.id);
}
