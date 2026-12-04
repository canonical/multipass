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

#include "tests/unit/common.h"
#include "tests/unit/mock_environment_helpers.h"

#include <multipass/snap_utils.h>
#include <src/platform/backends/qemu/qemu_vm_process_spec.h>

#include <QDir>
#include <QString>
#include <QStringList>
#include <QTemporaryDir>

namespace mp = multipass;
namespace mpt = multipass::test;
namespace mpu = multipass::utils;
using namespace testing;

struct TestQemuVMProcessSpec : public Test
{
    const mp::VirtualMachineDescription desc{.num_cores = 2,
                                             .mem_size = mp::MemorySize{"3G"},
                                             .disk_space = mp::MemorySize{"4G"},
                                             .vm_name = "vm_name",
                                             .zone = "zone1",
                                             .default_mac_address = "00:11:22:33:44:55",
                                             .extra_interfaces = {},
                                             .ssh_username = "ssh_username",
                                             .image = {.image_path = "/path/to/image",
                                                       .id = "",
                                                       .original_release = "",
                                                       .current_release = "",
                                                       .release_date = "",
                                                       .os = "",
                                                       .aliases = {}},
                                             .cloud_init_iso = mp::Path{"/path/to/cloud_init.iso"},
                                             .metadata = {},
                                             .state = {},
                                             .clone_count = 0,
                                             .deleted = false,
                                             .mounts = {}};
    const QStringList platform_args{
        {"--enable-kvm", "-nic", "tap,ifname=tap_device,script=no,downscript=no"}};
    const std::unordered_map<std::string, std::pair<std::string, QStringList>> mount_args{
        {"path/to/target",
         {"path/to/source",
          {"-virtfs",
           "local,security_model=passthrough,uid_map=1000:1000,gid_map=1000:1000,path=path/to/"
           "target,mount_tag=m810e457178f448d9afffc9d950d726"}}}};
};

TEST_F(TestQemuVMProcessSpec, defaultArgumentsCorrect)
{
    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, std::nullopt);

#if defined Q_PROCESSOR_S390
    const auto storage_interface = "virtio-scsi-ccw";
#else
    const auto storage_interface = "virtio-scsi-pci";
#endif
    const auto expected_uuid = QString::fromStdString(multipass::utils::make_uuid(desc.vm_name));
    EXPECT_EQ(spec.arguments(),
              QStringList({"-L",
                           spec.firmware_path(),
                           "--enable-kvm",
                           "-nic",
                           "tap,ifname=tap_device,script=no,downscript=no",
                           "-device",
                           QString::fromStdString(fmt::format("{},id=scsi0", storage_interface)),
                           "-drive",
                           "file=/path/to/image,if=none,format=qcow2,discard=unmap,id=hda",
                           "-device",
                           "scsi-hd,drive=hda,bus=scsi0.0",
                           "-smp",
                           "2",
                           "-m",
                           "3072M",
                           "-qmp",
                           "stdio",
                           "-chardev",
                           "null,id=char0",
                           "-serial",
                           "chardev:char0",
                           "-nographic",
                           "-cdrom",
                           "/path/to/cloud_init.iso",
                           "-uuid",
                           expected_uuid,
                           "-virtfs",
                           "local,security_model=passthrough,uid_map=1000:1000,gid_map=1000:1000,"
                           "path=path/to/target,mount_tag=m810e457178f448d9afffc9d950d726"}));
}

TEST_F(TestQemuVMProcessSpec, resumeArgumentsTakenFromResumedata)
{
    const mp::QemuVMProcessSpec::ResumeData resume_data{.suspend_tag = "suspend_tag",
                                                        .machine_type = "machine_type",
                                                        .arguments = {"-one", "-two"}};

    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, resume_data);

    EXPECT_EQ(spec.arguments(),
              QStringList({"-L",
                           spec.firmware_path(),
                           "-one",
                           "-two",
                           "-loadvm",
                           "suspend_tag",
                           "-machine",
                           "machine_type"})
                  << mount_args.begin()->second.second);
}

TEST_F(TestQemuVMProcessSpec, resumeWithMissingMachineTypeGuessesCorrectly)
{
    mp::QemuVMProcessSpec::ResumeData resume_data_missing_machine_info;
    resume_data_missing_machine_info.suspend_tag = "suspend_tag";
    resume_data_missing_machine_info.arguments = QStringList{"-args"};

    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, resume_data_missing_machine_info);

    EXPECT_EQ(spec.arguments(),
              QStringList({"-L", spec.firmware_path(), "-args", "-loadvm", "suspend_tag"})
                  << mount_args.begin()->second.second);
}

TEST_F(TestQemuVMProcessSpec, resumeRefreshesStaleFirmwarePaths)
{
    const mp::QemuVMProcessSpec::ResumeData resume_data{
        "suspend_tag",
        "machine_type",
        {"-L",
         "/snap/multipass/12345/Resources/qemu",
         "-drive",
         "file=/snap/multipass/12345/Resources/qemu/edk2-x86_64-code.fd,if=pflash,readonly=on",
         "-drive",
         "file=/path/to/instances/edk2-test/image.img,if=none,format=qcow2"}};

    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, resume_data);

    EXPECT_EQ(
        spec.arguments(),
        QStringList(
            {"-L",
             spec.firmware_path(),
             "-drive",
             QString("file=%1/edk2-x86_64-code.fd,if=pflash,readonly=on").arg(spec.firmware_path()),
             "-drive",
             "file=/path/to/instances/edk2-test/image.img,if=none,format=qcow2",
             "-loadvm",
             "suspend_tag",
             "-machine",
             "machine_type"})
            << mount_args.begin()->second.second);
}

TEST_F(TestQemuVMProcessSpec, resumeFixesVmnetFormat)
{
    const mp::QemuVMProcessSpec::ResumeData resume_data{
        .suspend_tag = "suspend_tag",
        .machine_type = "machine_type",
        .arguments = {"vmnet-macos,mode=shared,foo"}};

    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, resume_data);

    EXPECT_EQ(spec.arguments(),
              QStringList({"-L",
                           spec.firmware_path(),
                           "vmnet-shared,foo",
                           "-loadvm",
                           "suspend_tag",
                           "-machine",
                           "machine_type"})
                  << mount_args.begin()->second.second);
}

TEST_F(TestQemuVMProcessSpec, apparmorProfileIncludesFileMountPerms)
{
    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, std::nullopt);

    EXPECT_THAT(spec.apparmor_profile().toStdString(), HasSubstr("path/to/source/ rw"));
    EXPECT_THAT(spec.apparmor_profile().toStdString(), HasSubstr("path/to/source/** rwlk"));
}

TEST_F(TestQemuVMProcessSpec, apparmorProfileHasCorrectName)
{
    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, std::nullopt);

    EXPECT_THAT(spec.apparmor_profile().toStdString(),
                HasSubstr("profile multipass.vm_name.qemu-system-"));
}

TEST_F(TestQemuVMProcessSpec, apparmorProfileIncludesDiskImages)
{
    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, std::nullopt);

    EXPECT_THAT(spec.apparmor_profile().toStdString(), HasSubstr("/path/to/image rwk,"));
    EXPECT_THAT(spec.apparmor_profile().toStdString(), HasSubstr("/path/to/cloud_init.iso rk,"));
}

TEST_F(TestQemuVMProcessSpec, apparmorProfileIdentifier)
{
    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, std::nullopt);

    EXPECT_EQ(spec.identifier(), "vm_name");
}

TEST_F(TestQemuVMProcessSpec, apparmorProfileRunningAsSnapCorrect)
{
    const QByteArray snap_name{"multipass"};
    QTemporaryDir snap_dir;

    mpt::SetEnvScope e("SNAP", snap_dir.path().toUtf8());
    mpt::SetEnvScope e2("SNAP_NAME", snap_name);
    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, std::nullopt);

    EXPECT_THAT(spec.apparmor_profile().toStdString(),
                HasSubstr("signal (receive) peer=snap.multipass.multipassd"));
    EXPECT_THAT(spec.apparmor_profile().toStdString(),
                HasSubstr(spec.firmware_path().toStdString()));
    EXPECT_THAT(spec.apparmor_profile().toStdString(), HasSubstr(spec.program().toStdString()));
}

TEST_F(TestQemuVMProcessSpec, apparmorProfileRunningAsSymlinkedSnapCorrect)
{
    const QByteArray snap_name{"multipass"};
    QTemporaryDir snap_dir, link_dir;

    link_dir.remove();
    QFile::link(snap_dir.path(), link_dir.path());

    mpt::SetEnvScope e("SNAP", link_dir.path().toUtf8());
    mpt::SetEnvScope e2("SNAP_NAME", snap_name);
    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, std::nullopt);

    EXPECT_THAT(spec.apparmor_profile().toStdString(),
                HasSubstr(spec.firmware_path().toStdString()));
    EXPECT_THAT(spec.apparmor_profile().toStdString(), HasSubstr(spec.program().toStdString()));
}

TEST_F(TestQemuVMProcessSpec, apparmorProfileNotRunningAsSnapCorrect)
{
    const QByteArray snap_name{"multipass"};

    mpt::UnsetEnvScope e("SNAP");
    mpt::SetEnvScope e2("SNAP_NAME", snap_name);
    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, std::nullopt);
    EXPECT_THAT(spec.apparmor_profile().toStdString(),
                HasSubstr("signal (receive) peer=unconfined"));
    EXPECT_THAT(spec.apparmor_profile().toStdString(),
                HasSubstr(spec.firmware_path().toStdString()));
    EXPECT_THAT(spec.apparmor_profile().toStdString(), HasSubstr(spec.program().toStdString()));
}

TEST_F(TestQemuVMProcessSpec, apparmorProfileLetsBridgeHelperRunInSnap)
{
    const QByteArray snap_name{"multipass"};
    QTemporaryDir snap_dir;

    mpt::SetEnvScope e("SNAP", snap_dir.path().toUtf8());
    mpt::SetEnvScope e2("SNAP_NAME", snap_name);
    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, std::nullopt);

    EXPECT_THAT(spec.apparmor_profile().toStdString(),
                HasSubstr(QString(" %1/bin/bridge_helper").arg(mpu::snap_dir()).toStdString()));
}

TEST_F(TestQemuVMProcessSpec, apparmorProfileLetsBridgeHelperRunOutsideSnap)
{
    const QByteArray snap_name{"multipass"};

    mpt::UnsetEnvScope e("SNAP");
    mpt::SetEnvScope e2("SNAP_NAME", snap_name);
    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, std::nullopt);

    EXPECT_THAT(spec.apparmor_profile().toStdString(), HasSubstr(" /bin/bridge_helper"));
}

TEST_F(TestQemuVMProcessSpec, gpuDisabledByDefault)
{
    EXPECT_FALSE(desc.gpu);

    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, std::nullopt);
    const auto args = spec.arguments();

    EXPECT_TRUE(args.contains("-nographic"));
    EXPECT_FALSE(args.contains("-vga"));
    EXPECT_FALSE(args.contains("-display"));
    EXPECT_THAT(spec.apparmor_profile().toStdString(), Not(HasSubstr("/dev/dri")));
}

#if defined MULTIPASS_PLATFORM_LINUX
TEST_F(TestQemuVMProcessSpec, gpuArgumentsReplaceNographic)
{
    mpt::SetEnvScope e("MP_RENDER_NODE", "/dev/dri/renderD129");
    auto gpu_desc = desc;
    gpu_desc.gpu = true;

    mp::QemuVMProcessSpec spec(gpu_desc, platform_args, mount_args, std::nullopt);
    const auto args = spec.arguments();

    EXPECT_FALSE(args.contains("-nographic"));
    EXPECT_TRUE(args.join(' ').contains(
        "-vga none -parallel none -device virtio-gpu-gl-pci,hostmem=4G,blob=true,venus=true "
        "-display egl-headless,rendernode=/dev/dri/renderD129"));
    // QMP on stdio and the serial null chardev are preserved
    EXPECT_TRUE(args.join(' ').contains("-qmp stdio -chardev null,id=char0 -serial chardev:char0 "
                                        "-vga none"));
    EXPECT_TRUE(args.join(' ').contains("-cdrom /path/to/cloud_init.iso"));
}

TEST_F(TestQemuVMProcessSpec, gpuRejectsNonRenderNodeOverride)
{
    mpt::SetEnvScope e("MP_RENDER_NODE", "/dev/dri/card0");
    auto gpu_desc = desc;
    gpu_desc.gpu = true;

    mp::QemuVMProcessSpec spec(gpu_desc, platform_args, mount_args, std::nullopt);

    EXPECT_THROW(spec.arguments(), std::runtime_error);
    EXPECT_THROW(spec.apparmor_profile(), std::runtime_error);
}

TEST_F(TestQemuVMProcessSpec, gpuApparmorProfileGrantsOnlySelectedRenderNode)
{
    mpt::SetEnvScope e("MP_RENDER_NODE", "/dev/dri/renderD129");
    auto gpu_desc = desc;
    gpu_desc.gpu = true;

    mp::QemuVMProcessSpec spec(gpu_desc, platform_args, mount_args, std::nullopt);
    const auto profile = spec.apparmor_profile().toStdString();

    EXPECT_THAT(profile, HasSubstr("/dev/dri/renderD129 rw,"));
    EXPECT_THAT(profile, HasSubstr("virgl_render_server ix,"));
    EXPECT_THAT(profile, HasSubstr("/{etc,usr/share}/glvnd/egl_vendor.d/{,*} r,"));
    EXPECT_THAT(profile, HasSubstr("revision,config,uevent} r,"));
    EXPECT_THAT(profile, Not(HasSubstr("renderD128")));
}

TEST_F(TestQemuVMProcessSpec, resumeKeepsGpuArgumentsWhenGpuEnabled)
{
    auto gpu_desc = desc;
    gpu_desc.gpu = true;
    const mp::QemuVMProcessSpec::ResumeData resume_data{
        "suspend_tag",
        "machine_type",
        {"-device", "virtio-gpu-gl-pci,hostmem=4G,blob=true,venus=true"}};

    mp::QemuVMProcessSpec spec(gpu_desc, platform_args, mount_args, resume_data);

    EXPECT_TRUE(spec.arguments().contains("virtio-gpu-gl-pci,hostmem=4G,blob=true,venus=true"));
}

TEST_F(TestQemuVMProcessSpec, resumeRefusesToAddGpu)
{
    auto gpu_desc = desc;
    gpu_desc.gpu = true;
    const mp::QemuVMProcessSpec::ResumeData resume_data{"suspend_tag",
                                                       "machine_type",
                                                       {"-one"}};

    mp::QemuVMProcessSpec spec(gpu_desc, platform_args, mount_args, resume_data);

    EXPECT_THROW(spec.arguments(), std::runtime_error);
}

TEST_F(TestQemuVMProcessSpec, resumeRefusesToDropGpu)
{
    const mp::QemuVMProcessSpec::ResumeData resume_data{
        "suspend_tag",
        "machine_type",
        {"-device", "virtio-gpu-gl-pci,hostmem=4G,blob=true,venus=true"}};

    mp::QemuVMProcessSpec spec(desc, platform_args, mount_args, resume_data);

    EXPECT_THROW(spec.arguments(), std::runtime_error);
}
#else
TEST_F(TestQemuVMProcessSpec, gpuIsInertOutsideLinux)
{
    auto gpu_desc = desc;
    gpu_desc.gpu = true;

    mp::QemuVMProcessSpec spec(gpu_desc, platform_args, mount_args, std::nullopt);

    EXPECT_TRUE(spec.arguments().contains("-nographic"));
    EXPECT_FALSE(spec.arguments().contains("-display"));
}
#endif
