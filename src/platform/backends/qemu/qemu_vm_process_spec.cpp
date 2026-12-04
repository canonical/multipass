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

#include "qemu_vm_process_spec.h"

#include <multipass/exceptions/snap_environment_exception.h>
#include <multipass/format.h>
#include <multipass/logging/log.h>
#include <multipass/platform.h>
#include <multipass/snap_utils.h>
#include <shared/linux/backend_utils.h>

#include <QCoreApplication>
#include <QDir>
#include <QRegularExpression>

#include <algorithm>
#include <stdexcept>

namespace mp = multipass;
namespace mpl = multipass::logging;
namespace mpu = multipass::utils;

namespace
{
#if defined MULTIPASS_PLATFORM_LINUX
constexpr auto render_node_env_var = "MP_RENDER_NODE";
const QRegularExpression render_node_regex{QStringLiteral("^/dev/dri/renderD[0-9]+$")};

// The host render node handed to QEMU's egl-headless display: an explicit MP_RENDER_NODE override
// or else the lowest-numbered /dev/dri/renderD*. Restricted to render nodes, as the value is also
// interpolated into the AppArmor profile.
QString select_render_node(const std::string& vm_name)
{
    QString node;
    if (const auto override_node = qEnvironmentVariable(render_node_env_var);
        !override_node.isEmpty())
    {
        node = override_node;
    }
    else
    {
        const auto nodes = QDir{"/dev/dri"}.entryList({"renderD*"},
                                                       QDir::System | QDir::Files,
                                                       QDir::Name);
        if (!nodes.isEmpty())
            node = QDir{"/dev/dri"}.filePath(nodes.first());
    }

    if (node.isEmpty())
        throw std::runtime_error{"GPU requested but no host render node (/dev/dri/renderD*) found"};
    if (!render_node_regex.match(node).hasMatch())
        throw std::runtime_error{fmt::format("GPU requested but '{}' is not a render node "
                                             "(expected /dev/dri/renderD<N>)",
                                             node)};

    mpl::info(vm_name, "using host render node '{}' for GPU", node);
    return node;
}

bool has_gpu_device(const QStringList& args)
{
    return std::any_of(args.cbegin(), args.cend(), [](const QString& arg) {
        return arg.startsWith("virtio-gpu-gl-pci");
    });
}
#endif

bool gpu_enabled(const mp::VirtualMachineDescription& desc)
{
#if defined MULTIPASS_PLATFORM_LINUX
    return desc.gpu;
#else
    if (desc.gpu)
        mpl::warn(desc.vm_name, "GPU requested but only supported on Linux; ignoring");
    return false;
#endif
}
} // namespace

mp::QemuVMProcessSpec::QemuVMProcessSpec(const mp::VirtualMachineDescription& desc,
                                         const QStringList& platform_args,
                                         const mp::QemuVirtualMachine::MountArgs& mount_args,
                                         const std::optional<ResumeData>& resume_data)
    : desc{desc}, platform_args{platform_args}, mount_args{mount_args}, resume_data{resume_data}
{
}

QStringList mp::QemuVMProcessSpec::arguments() const
{
    QStringList args;
    if (resume_data)
    {
        args = resume_data->arguments;

#if defined MULTIPASS_PLATFORM_LINUX
        // Never silently change the GPU topology of a suspended VM.
        if (has_gpu_device(args) != desc.gpu)
            throw std::runtime_error{
                fmt::format("Cannot resume {}: GPU setting differs from the suspended instance",
                            desc.vm_name)};
#endif

        // Recorded firmware paths may point to a stale install location (e.g. an old
        // snap revision), so refresh them. VMs suspended by older versions lack -L.
        const auto stable_firmware_path = QemuPlatform::stable_firmware_path();
        if (const auto i = args.indexOf("-L"); i >= 0 && i + 1 < args.size())
        {
            args[i + 1] = stable_firmware_path;
        }
        else
        {
            args.prepend(stable_firmware_path);
            args.prepend("-L");
        }
        // `-drive file=` paths are not resolved via -L, so refresh them too.
        args.replaceInStrings(QRegularExpression{"(?<=^file=)[^,]*(?=/edk2-[^/,]+-code\\.fd,)"},
                              stable_firmware_path);

        // need to append extra arguments for resume
        args << "-loadvm" << resume_data->suspend_tag;

        QString machine_type = resume_data->machine_type;
        if (!machine_type.isEmpty())
        {
            args << "-machine" << machine_type;
        }
        else
        {
            mpl::info(desc.vm_name,
                      "Cannot determine QEMU machine type. Falling back to system default.");
        }

        args.replaceInStrings(QRegularExpression("helper=.*bridge_helper"),
                              "helper=./bridge_helper");
        // need to fix old-style vmnet arguments
        // TODO: remove in due time
        args.replaceInStrings("vmnet-macos,mode=shared,", "vmnet-shared,");
    }
    else
    {
        // The UUID needs to be unique per VM and must be consistent across boots.
        const auto vm_uuid = QString::fromStdString(utils::make_uuid(desc.vm_name));
        auto mem_size =
            QString::number(desc.mem_size.in_megabytes()) + 'M'; /* flooring here; format documented
in `man qemu-system`, under `-m` option; including suffix to avoid relying on default unit */
        // clang-format off
        // Tell QEMU where to look for the BIOS files
        args << "-L"
             << QemuPlatform::stable_firmware_path();
        args << platform_args;
        // The VM image itself
        args << "-device"
#if defined Q_PROCESSOR_S390
             << "virtio-scsi-ccw,id=scsi0"
#else
             << "virtio-scsi-pci,id=scsi0"
#endif
             << "-drive"
             << QString("file=%1,if=none,format=qcow2,discard=unmap,id=hda")
                    .arg(MP_PLATFORM.path_to_qstr(desc.image.image_path))
             << "-device"
             << "scsi-hd,drive=hda,bus=scsi0.0";
        // Number of cpu cores
        args << "-smp" << QString::number(desc.num_cores);
        // Memory to use for VM
        args << "-m" << mem_size;
        // Control interface
        args << "-qmp"
             << "stdio";
        // No console
        args << "-chardev"
             // TODO Read and log machine output when verbose
             << "null,id=char0"
             << "-serial"
             << "chardev:char0";
        if (gpu_enabled(desc))
        {
#if defined MULTIPASS_PLATFORM_LINUX
            // Opt-in headless GPU (Venus) in place of -nographic: no VGA, no default parallel
            // port, and an EGL headless display on the host render node. -qmp already disables
            // QEMU's default monitor, and serial stays on the null chardev above.
            args << "-vga"
                 << "none"
                 << "-parallel"
                 << "none"
                 << "-device"
                 << "virtio-gpu-gl-pci,hostmem=4G,blob=true,venus=true"
                 << "-display"
                 << QString{"egl-headless,rendernode=%1"}.arg(select_render_node(desc.vm_name));
#endif
        }
        else
        {
            // TODO Add a debugging mode with access to console
            args << "-nographic";
        }
        // Cloud-init disk
        args << "-cdrom" << desc.cloud_init_iso;
        // To make `/sys/class/dmi/id/product_uuid` present
        args << "-uuid" << vm_uuid;
        // clang-format on
    }

    for (const auto& [_, mount_data] : mount_args)
    {
        const auto& [__, mount_args] = mount_data;
        args << mount_args;
    }

    return args;
}

QString mp::QemuVMProcessSpec::apparmor_profile() const
{
    // Following profile is based on /etc/apparmor.d/abstractions/libvirt-qemu
    QString profile_template(R"END(
#include <tunables/global>
profile %1 flags=(attach_disconnected) {
  #include <abstractions/base>
  #include <abstractions/consoles>
  #include <abstractions/nameservice>

  # required for reading disk images
  capability dac_override,
  capability dac_read_search,
  capability chown,

  # Enables modifying of file ownership and permissions
  capability fsetid,
  capability fowner,

  # needed to drop privileges
  capability setgid,
  capability setuid,

  # for bridge helper
  capability net_admin,
  capability net_raw,

  network inet stream,
  network inet6 stream,

  # Allow multipassd send qemu signals
  signal (receive) peer=%2,

  /dev/net/tun rw,
  /dev/kvm rw,
  /dev/ptmx rw,
  /dev/kqemu rw,
  @{PROC}/*/status r,
  # When qemu is signaled to terminate, it will read cmdline of signaling
  # process for reporting purposes. Allowing read access to a process
  # cmdline may leak sensitive information embedded in the cmdline.
  @{PROC}/@{pid}/cmdline r,
  # Per man(5) proc, the kernel enforces that a thread may
  # only modify its comm value or those in its thread group.
  owner @{PROC}/@{pid}/task/@{tid}/comm rw,
  @{PROC}/sys/kernel/cap_last_cap r,
  owner @{PROC}/*/auxv r,
  @{PROC}/sys/vm/overcommit_memory r,

  # access to firmware's etc (selectively chosen for multipass' usage)
  %3 r,

  # for save and resume
  /{usr/,}bin/dash rmix,
  /{usr/,}bin/dd rmix,
  /{usr/,}bin/cat rmix,

  # to execute bridge helper
  %4/bin/bridge_helper ix,

  # for restore
  /{usr/,}bin/bash rmix,

  # for file-posix getting limits since 9103f1ce
  /sys/devices/**/block/*/queue/max_segments r,

  # for gathering information about available host resources
  /sys/devices/system/cpu/ r,
  /sys/devices/system/node/ r,
  /sys/devices/system/node/node[0-9]*/meminfo r,
  /sys/module/vhost/parameters/max_mem_regions r,

  # binary and its libs
  %5 ixr,
  %4/{,usr/}lib/{,@{multiarch}/}{,**/}*.so* rm,

  # CLASSIC ONLY: need to specify required libs from core snap
  /{,var/lib/snapd/}snap/core18/*/{,usr/}lib/@{multiarch}/{,**/}*.so* rm,

  # Disk images
  %6 rwk,  # QCow2 filesystem image
  %7 rk,   # cloud-init ISO

  # allow full access just to user-specified mount directories on the host
  %8
  %9
}
    )END");

    /* Customisations depending on if running inside snap or not */
    QString root_dir;    // root directory: either "" or $SNAP
    QString signal_peer; // who can send kill signal to qemu
    QString firmware;    // location of bootloader firmware needed by qemu
    QString mount_dirs;  // directories on host that are mounted
    QString gpu_rules;   // extra rules for instances with a GPU; empty otherwise

    for (const auto& [_, mount_data] : mount_args)
    {
        const auto& [source_path, __] = mount_data;
        mount_dirs += QString::fromStdString(source_path) + "/ rw,\n  ";
        mount_dirs += QString::fromStdString(source_path) + "/** rwlk,\n  ";
    }

    firmware = firmware_path() + "/*";

    try
    {
        root_dir = mpu::snap_dir();
        signal_peer = "snap.multipass.multipassd"; // only multipassd can send qemu signals
    }
    catch (const mp::SnapEnvironmentException&)
    {
        signal_peer = "unconfined";
    }

    // root_dir is set in the try above; rebuild gpu_rules now that we know the location.
#if defined MULTIPASS_PLATFORM_LINUX
    if (desc.gpu)
    {
        gpu_rules = QString{R"END(# headless GPU (Venus via virglrenderer)
  /dev/dri/ r,
  %1 rw,
  /sys/dev/char/ r,
  /sys/devices/pci[0-9]*/**/{vendor,device,subsystem_vendor,subsystem_device,revision,config,uevent} r,
  /usr/share/libdrm/amdgpu.ids r,
  /{etc,usr/share}/glvnd/egl_vendor.d/{,*} r,
  /usr/share/egl/egl_external_platform.d/{,*} r,
  /sys/devices/pci[0-9]*/**/drm/** r,
  /run/udev/data/c226:* r,
  /{etc,usr/share}/vulkan/{,**} r,
  /{etc,usr/share}/drirc.d/{,**} r,
  /etc/drirc r,
  /dev/shm/{,**} rw,
  %2/{,usr/}{libexec,lib/@{multiarch}}/virgl_render_server ix,
  %2/gpu-2404/** rm,
  %2/usr/share/vulkan/{,**} r,)END"}
                        .arg(select_render_node(desc.vm_name), root_dir);
    }
#endif

    return profile_template.arg(apparmor_profile_name(),
                                signal_peer,
                                firmware,
                                root_dir,
                                program(),
                                QString::fromStdString(desc.image.image_path),
                                desc.cloud_init_iso,
                                mount_dirs,
                                gpu_rules);
}

QString mp::QemuVMProcessSpec::identifier() const
{
    return QString::fromStdString(desc.vm_name);
}

QString mp::QemuVMProcessSpec::working_directory() const
{
    return QDir(QCoreApplication::applicationDirPath()).absolutePath();
}
