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

#include "qemu_virtual_machine.h"
#include "qemu_mount_handler.h"
#include "qemu_snapshot.h"
#include "qemu_vm_process_spec.h"
#include "qemu_vmstate_process_spec.h"

#include <multipass/constants.h>
#include <multipass/exceptions/ip_unavailable_exception.h>
#include <multipass/exceptions/start_exception.h>
#include <multipass/exceptions/virtual_machine_state_exceptions.h>
#include <multipass/file_ops.h>
#include <multipass/format.h>
#include <multipass/ip_address.h>
#include <multipass/json_utils.h>
#include <multipass/logging/log.h>
#include <multipass/memory_size.h>
#include <multipass/platform.h>
#include <multipass/top_catch_all.h>
#include <multipass/utils/qemu_img_utils.h>
#include <multipass/vm_mount.h>
#include <multipass/vm_status_monitor.h>

#include <QFile>
#include <QProcess>
#include <QRegularExpression>
#include <QString>
#include <QTemporaryFile>

#include <cerrno>
#include <csignal>
#include <limits>
#include <sys/wait.h>
#include <thread>

#include <cassert>

namespace mp = multipass;
namespace mpl = mp::logging;

using namespace std::chrono_literals;

namespace
{
constexpr auto suspend_tag = "suspend";
constexpr auto machine_type_key = "machine_type";
constexpr auto arguments_key = "arguments";
constexpr auto mount_data_key = "mount_data";
constexpr auto mount_source_key = "source";
constexpr auto mount_arguments_key = "arguments";

constexpr int kill_process_timeout = 5000; // unit: ms, 5 seconds timeout for killing the process

QString get_vm_machine(const boost::json::value& metadata)
{
    return mp::lookup_or<QString>(metadata, machine_type_key, {});
}

// QProcess only learns that a child died once the Qt event loop delivers the notification, which
// can be arbitrarily delayed. Ask the OS directly instead.
bool qemu_process_is_alive(const mp::Process& process)
{
    const auto pid = process.process_id();
    if (pid <= 0) // nothing to check (e.g. the process has not started yet)
        return true;

    if (pid > static_cast<qint64>(std::numeric_limits<pid_t>::max()))
    {
        // Defensive: a pid like this cannot name a real child on this platform
        mpl::warn(qUtf8Printable(process.program()),
                  "cannot check process {}: pid out of range; assuming alive",
                  pid);
        return true;
    }

    const auto os_pid = static_cast<pid_t>(pid);
#ifdef WNOWAIT
    siginfo_t info{};
    int ret = 0;
    do
        ret = waitid(P_PID, os_pid, &info, WEXITED | WNOHANG | WNOWAIT);
    while (ret == -1 && errno == EINTR);

    if (ret == -1)
    {
        // ECHILD: the pid is not (or no longer) an unwaited-for child of ours, i.e. it already
        // exited and was reaped. Anything else is unexpected: assume alive and let the usual
        // QProcess-based mechanisms decide.
        return errno != ECHILD;
    }

    // WNOWAIT leaves the exit status consumable, so QProcess can still reap the child and emit
    // its finished signal afterwards. With WNOHANG, an exited child is reported with its pid in
    // si_pid, while a child that has not exited leaves si_pid zeroed.
    return info.si_pid == 0;
#else
    // WNOWAIT, which is needed to inspect a child without consuming its exit status, is not
    // available on this platform: fall back to a zero-signal kill existence check. Zombie
    // detection is best-effort there (an exited-but-unreaped child still counts as existing);
    // the usual QProcess-based mechanisms remain the authority.
    return kill(os_pid, 0) == 0 || errno != ESRCH;
#endif
}

QStringList get_arguments(const boost::json::value& metadata)
{
    return mp::lookup_or<QStringList>(metadata, arguments_key, {});
}

auto mount_args_from_json(const boost::json::object& object)
{
    mp::QemuVirtualMachine::MountArgs mount_args;
    if (!object.contains(mount_data_key))
        return mount_args;

    const auto& mount_data_map = object.at(mount_data_key).as_object();
    for (const auto& [tag, mount_data] : mount_data_map)
    {
        const auto& source = mount_data.at(mount_source_key);
        const auto& args = mount_data.at(mount_arguments_key);
        try
        {
            mount_args[tag] = {value_to<std::string>(source), value_to<QStringList>(args)};
        }
        catch (const boost::system::system_error& e)
        {
            if (e.code() == boost::json::error::not_string)
                continue;
            throw;
        }
    }
    return mount_args;
}

auto make_qemu_process(const mp::VirtualMachineDescription& desc,
                       const std::optional<boost::json::object>& resume_metadata,
                       const mp::QemuVirtualMachine::MountArgs& mount_args,
                       const QStringList& platform_args)
{
    if (!MP_FILEOPS.exists(desc.image.image_path) || !QFile::exists(desc.cloud_init_iso))
    {
        throw std::runtime_error("cannot start VM without an image");
    }

    std::optional<mp::QemuVMProcessSpec::ResumeData> resume_data;
    if (resume_metadata)
    {
        const auto& data = resume_metadata.value();
        resume_data = mp::QemuVMProcessSpec::ResumeData{.suspend_tag = suspend_tag,
                                                        .machine_type = get_vm_machine(data),
                                                        .arguments = get_arguments(data)};
    }

    auto process_spec = std::make_unique<mp::QemuVMProcessSpec>(desc,
                                                                platform_args,
                                                                mount_args,
                                                                resume_data);
    auto process = mp::platform::make_process(std::move(process_spec));

    mpl::debug(desc.vm_name, "process working dir '{}'", process->working_directory());
    mpl::info(desc.vm_name, "process program '{}'", process->program());
    mpl::info(desc.vm_name, "process arguments '{}'", process->arguments().join(", "));
    return process;
}

boost::json::object qmp_execute_json(const QString& cmd)
{
    return {{"execute", cmd.toStdString()}};
}

boost::json::object hmc_to_qmp_json(const QString& command_line)
{
    auto qmp = qmp_execute_json("human-monitor-command");
    qmp["arguments"] = {{"command-line", command_line.toStdString()}};
    return qmp;
}

std::string get_qemu_machine_type(const QStringList& platform_args)
{
    QTemporaryFile dump_file;
    if (!dump_file.open())
    {
        return "";
    }

    auto process_spec = std::make_unique<mp::QemuVmStateProcessSpec>(dump_file.fileName(),
                                                                     platform_args);
    auto process = mp::platform::make_process(std::move(process_spec));
    auto process_state = process->execute();

    if (!process_state.completed_successfully())
    {
        throw std::runtime_error(fmt::format(
            "Internal error: qemu-system-{} failed getting vmstate ({}) with output:\n{}",
            HOST_ARCH,
            process_state.failure_message(),
            process->read_all_standard_error()));
    }

    if (auto data = dump_file.readAll(); !data.isEmpty())
    {
        auto vmstate = boost::json::parse(std::string_view(data));
        return mp::lookup_or<std::string>(
            mp::lookup_or<boost::json::value>(vmstate, "vmschkmachine", {}),
            "Name",
            "");
    }
    return "";
}

auto mount_args_to_json(const mp::QemuVirtualMachine::MountArgs& mount_args)
{
    boost::json::object object;
    for (const auto& [tag, mount_data] : mount_args)
    {
        const auto& [source, args] = mount_data;
        object[tag] = {{mount_source_key, source},
                       {mount_arguments_key, boost::json::value_from(args)}};
    }
    return object;
}

auto generate_metadata(const QStringList& platform_args,
                       const QStringList& proc_args,
                       const mp::QemuVirtualMachine::MountArgs& mount_args)
{
    return boost::json::object{{machine_type_key, get_qemu_machine_type(platform_args)},
                               {arguments_key, boost::json::value_from(proc_args)},
                               {mount_data_key, mount_args_to_json(mount_args)}};
}

QStringList extract_snapshot_tags(const QByteArray& snapshot_list_output_stream)
{
    QStringList lines = QString{snapshot_list_output_stream}.split('\n');
    QStringList snapshot_tags;

    // Snapshot list:
    // ID        TAG               VM SIZE                DATE     VM CLOCK     ICOUNT
    // 2         @s2                   0 B 2024-06-11 23:22:59 00:00:00.000          0
    // 3         @s3                   0 B 2024-06-12 12:30:37 00:00:00.000          0

    // The first two lines are headers
    for (int i = 2; i < lines.size(); ++i)
    {
        // Qt::SkipEmptyParts improve the robustness of the code, it can keep the result correct in
        // the case of leading and trailing spaces.
        QStringList entries = lines[i].split(QRegularExpression{R"(\s+)"}, Qt::SkipEmptyParts);

        if (entries.count() >= 2)
        {
            snapshot_tags.append(entries[1]);
        }
    }

    return snapshot_tags;
}

} // namespace

mp::QemuVirtualMachine::QemuVirtualMachine(const VirtualMachineDescription& desc,
                                           QemuPlatform* qemu_platform,
                                           VMStatusMonitor& monitor,
                                           const SSHKeyProvider& key_provider,
                                           AvailabilityZone& zone,
                                           const Path& instance_dir,
                                           bool remove_snapshots)
    : BaseVirtualMachine{!zone.is_available()
                             ? State::unavailable
                             : (mp::backend::instance_image_has_snapshot(desc.image.image_path,
                                                                         suspend_tag)
                                    ? State::suspended
                                    : State::stopped),
                         desc.vm_name,
                         desc,
                         monitor,
                         key_provider,
                         zone,
                         instance_dir},
      qemu_platform{qemu_platform},
      mount_args{mount_args_from_json(monitor.retrieve_metadata_for(vm_name))}
{
    connect_vm_signals();

    // only for clone case where the vm recreation purges the snapshot data
    if (remove_snapshots)
    {
        remove_snapshots_from_backend();
    }
}

mp::QemuVirtualMachine::~QemuVirtualMachine()
{
    if (vm_process)
    {
        update_shutdown_status = false;

        mp::top_catch_all(vm_name, [this]() {
            if (fetch_state() == State::running)
            {
                suspend();
            }
            else
            {
                shutdown();
            }
        });
    }
}

void mp::QemuVirtualMachine::start()
{
    qmp_negotiated = false;
    resume_in_flight = false;
    is_starting_from_suspend = false;
    qmp_pending_output.clear();
    saved_error_msg.clear(); // never surface a previous start's failure in this one

    initialize_vm_process();

    if (fetch_state() == State::suspended)
    {
        mpl::info(vm_name, "Resuming from a suspended state");

        update_shutdown_status = true;
        is_starting_from_suspend = true;
        network_deadline = std::chrono::steady_clock::now() + 5s;
    }
    else
    {
        // remove the mount arguments from the rest of the arguments, as they are stored separately
        // for easier retrieval
        auto proc_args = vm_process->arguments();
        for (const auto& [_, mount_data] : mount_args)
            for (const auto& arg : mount_data.second)
                proc_args.removeOne(arg);

        monitor.update_metadata_for(
            vm_name,
            generate_metadata(qemu_platform->vmstate_platform_args(), proc_args, mount_args));
    }

    vm_process->start();

    // While the resume is in flight, the finished/error handlers must leave the state alone:
    // the waits below own it (a finished signal can be delivered from inside wait_for_started's
    // event pump just as well as from a wait_for_ready_read, and there is no readiness check
    // running yet to sequence against). The ownership is established before the signals are
    // connected, so a QEMU that dies right after exec cannot run on_shutdown() with the instance
    // still starting: that would block the main thread on the shutdown condition wait, or null
    // the process under this function on a sticky shutdown_while_starting.
    if (is_starting_from_suspend)
        resume_in_flight = true;

    connect_vm_signals();

    if (!vm_process->wait_for_started())
    {
        // resume_in_flight deliberately stays set on this failure path: a finished or error
        // signal that Qt can still deliver for the dead process must stay suppressed so it
        // cannot touch the state; the snapshot stays intact for a retry and the next start()
        // clears the flag.
        auto process_state = vm_process->process_state();
        if (process_state.error)
        {
            mpl::error(vm_name, "Qemu failed to start: {}", process_state.error->message);
            throw std::runtime_error(
                fmt::format("failed to start qemu instance: {}", process_state.error->message));
        }
        else if (process_state.exit_code)
        {
            mpl::error(vm_name,
                       "Qemu quit unexpectedly with exit code {} and with output:\n{}",
                       process_state.exit_code.value(),
                       vm_process->read_all_standard_error());
            throw std::runtime_error(
                fmt::format("qemu quit unexpectedly with exit code {}, check logs for more details",
                            process_state.exit_code.value()));
        }
    }

    vm_process->write(QByteArray::fromStdString(serialize(qmp_execute_json("qmp_capabilities"))));

    // The handshake reply proves QEMU is alive and that -loadvm has been processed (QEMU
    // handles it before its main loop dispatches commands, and drops QMP events until the
    // handshake). A QEMU that dies instead fails the start here, leaving the suspended state
    // intact.
    if (is_starting_from_suspend)
        wait_for_resume();
}

void mp::QemuVirtualMachine::wait_for_resume()
{
    const auto deadline = std::chrono::steady_clock::now() + qmp_resume_timeout;

    // A dead QEMU must not pass as a resumed one: its finished handler defers to this wait while
    // the resume is in flight, so the death is handled and reported here instead. Always throws.
    const auto handle_dead_process = [&]() -> void {
        // Capture what QEMU reported before dying: stderr may already have been drained by
        // the ready-read handler (saved_error_msg), or may still be buffered.
        const auto buffered = vm_process ? QString::fromUtf8(vm_process->read_all_standard_error())
                                         : QString{};
        const auto output = buffered.isEmpty() ? QString::fromStdString(saved_error_msg) : buffered;

        if (const auto exit_code = vm_process ? vm_process->process_state().exit_code
                                              : std::nullopt;
            exit_code && *exit_code != 0)
            mpl::error(vm_name,
                       "Qemu quit unexpectedly with exit code {} while resuming from a "
                       "suspended state, with output:\n{}",
                       *exit_code,
                       output);
        else
            mpl::error(vm_name,
                       "Qemu quit unexpectedly while resuming from a suspended state, with "
                       "output:\n{}",
                       output);

        // The wait owns the state while the resume is in flight: hand it back and leave the
        // instance suspended, with its snapshot intact, so that the resume can be retried.
        resume_in_flight = false;
        update_shutdown_status = false; // the reap below must not shut the instance down
        set_state(State::suspended);

        // Reap through QProcess, so the finished handler reports the exit code; nothing is
        // left pending and the destructor has no process to worry about.
        if (vm_process)
        {
            if (vm_process->running())
                vm_process->wait_for_finished(0);
            vm_process.reset(nullptr);
        }
        update_shutdown_status = true; // the next start needs the error handlers active again

        throw StartException{
            vm_name,
            fmt::format("qemu quit unexpectedly while resuming from a suspended state{}",
                        output.isEmpty() ? std::string{} : fmt::format(":\n{}", output))};
    };

    while (!qmp_negotiated)
    {
        // Compute and clamp the remaining time once per iteration: handing a negative timeout to
        // QProcess would make it wait indefinitely.
        const auto remaining = std::chrono::duration_cast<std::chrono::milliseconds>(
            deadline - std::chrono::steady_clock::now());

        // Probe liveness before deciding anything else: death wins over both a completed
        // handshake and an expired deadline, since a QEMU can exit while the final wait is
        // pumping, and that must not be mistaken for a timeout.
        if (!vm_process || !qemu_process_is_alive(*vm_process))
            handle_dead_process();

        if (qmp_negotiated) // the handshake may have completed during the previous pump
            break;

        if (remaining <= std::chrono::milliseconds{0})
        {
            // QEMU is alive but has not completed the handshake yet: leave the rest of the
            // startup to the usual asynchronous readiness handling.
            resume_in_flight = false;
            mpl::info(vm_name, "Timed out waiting for QMP to confirm the resume");
            return;
        }

        if (!vm_process->wait_for_ready_read(remaining))
            std::this_thread::sleep_for(10ms); // avoid spinning on a silent (but alive) QEMU
    }

    // Final liveness check before declaring success: the handshake and the death can arrive from
    // the very same pump, whose finished delivery is deferred to this wait, so a successfully
    // negotiated QEMU may already be gone.
    if (!vm_process || !qemu_process_is_alive(*vm_process))
        handle_dead_process();

    // The handshake succeeded: hand state ownership back to the usual handlers, so later
    // finished/error_occurred signals (shutdowns, crashes) are processed again.
    resume_in_flight = false;
}

void mp::QemuVirtualMachine::shutdown(ShutdownPolicy shutdown_policy)
{
    std::unique_lock<std::mutex> lock{state_mutex};
    disconnect_vm_signals();

    try
    {
        check_state_for_shutdown(shutdown_policy);
    }
    catch (const VMStateIdempotentException& e)
    {
        mpl::log_message(mpl::Level::info, vm_name, e.what());
        return;
    }

    if (shutdown_policy == ShutdownPolicy::Poweroff)
    {
        mpl::info(vm_name, "Forcing shutdown");

        if (vm_process)
        {
            mpl::info(vm_name, "Killing process");
            force_shutdown = true;
            lock.unlock();
            vm_process->kill();
            if (vm_process != nullptr && !vm_process->wait_for_finished(kill_process_timeout))
            {
                throw std::runtime_error{fmt::format(
                    "The QEMU process did not finish within {} milliseconds after being killed",
                    kill_process_timeout)};
            }
        }
        else
        {
            mpl::debug(vm_name, "No process to kill");
        }

        const auto has_suspend_snapshot = mp::backend::instance_image_has_snapshot(
            desc.image.image_path,
            suspend_tag);
        if (has_suspend_snapshot != (fetch_state() == State::suspended)) // clang-format off
            mpl::warn(vm_name, "Image has {} suspension snapshot, but the state is {}",
                                                               has_suspend_snapshot ? "a" : "no",
                                                               fetch_state()); // clang-format on

        if (has_suspend_snapshot)
        {
            mpl::info(vm_name, "Deleting suspend image");
            mp::backend::delete_snapshot_from_image(desc.image.image_path, suspend_tag);
        }

        set_state(State::stopped);
    }
    else
    {
        lock.unlock();

        drop_ssh_session();

        if (vm_process && vm_process->running())
        {
            vm_process->write(
                QByteArray::fromStdString(serialize(qmp_execute_json("system_powerdown"))));
            if (vm_process->wait_for_finished(vm_shutdown_timeout))
            {
                lock.lock();
                set_state(State::stopped);
            }
            else
            {
                throw std::runtime_error{fmt::format(
                    "The QEMU process did not finish within {} milliseconds after being shutdown",
                    vm_shutdown_timeout)};
            }
        }
    }
}

void mp::QemuVirtualMachine::suspend()
{
    const auto state = cached_state();
    if ((state == State::running || state == State::delayed_shutdown) && vm_process->running())
    {
        if (update_shutdown_status)
        {
            set_state(State::suspending);
            update_shutdown_status = false;
        }

        drop_ssh_session();
        vm_process->write(QByteArray::fromStdString(
            serialize(hmc_to_qmp_json(QString{"savevm "} + suspend_tag))));
        vm_process->wait_for_finished(vm_shutdown_timeout);

        vm_process.reset(nullptr);
    }
    else if (state == State::stopped || state == State::suspended || state == State::unavailable)
    {
        // TODO: format state directly
        mpl::info(vm_name, "Ignoring suspend issued while stopped/suspended/unavailable");
        monitor.on_suspend();
    }
}

void mp::QemuVirtualMachine::on_started()
{
    set_state(State::starting);
    monitor.on_resume();
}

void mp::QemuVirtualMachine::on_error()
{
    set_state(State::stopped);
}

void mp::QemuVirtualMachine::on_shutdown()
{
    {
        std::unique_lock lock{state_mutex};
        const auto old_state = fetch_state();

        set_state(State::stopped);
        if (old_state == State::starting)
            state_wait.wait(lock, [this] { return shutdown_while_starting; });

        management_ip = std::nullopt;
        drop_ssh_session();
        vm_process.reset(nullptr);
    }

    monitor.on_shutdown();
}

void mp::QemuVirtualMachine::on_suspend()
{
    drop_ssh_session();
    // A suspend on destruction never leaves the running state, which is kept for the daemon to
    // resume the instance on its next start
    if (cached_state() == State::suspending)
        set_state(State::suspended);
    monitor.on_suspend();
}

void mp::QemuVirtualMachine::on_restart()
{
    drop_ssh_session();
    set_state(State::restarting);

    management_ip = std::nullopt;

    monitor.on_restart(vm_name);
}

std::optional<mp::IPAddress> mp::QemuVirtualMachine::management_ipv4()
{
    if (!management_ip)
        management_ip = qemu_platform->get_ip_for(desc.default_mac_address);

    return management_ip;
}

void mp::QemuVirtualMachine::wait_until_ssh_up(std::chrono::milliseconds timeout)
{
    BaseVirtualMachine::wait_until_ssh_up(timeout);

    if (is_starting_from_suspend)
    {
        emit on_delete_memory_snapshot();
        emit on_synchronize_clock();
    }
}

void mp::QemuVirtualMachine::initialize_vm_process()
{
    vm_process = make_qemu_process(desc,
                                   ((fetch_state() == State::suspended)
                                        ? std::make_optional(monitor.retrieve_metadata_for(vm_name))
                                        : std::nullopt),
                                   mount_args,
                                   qemu_platform->vm_platform_args(desc));

    QObject::connect(vm_process.get(), &Process::started, [this]() {
        mpl::info(vm_name, "process started");
        on_started();
    });

    QObject::connect(vm_process.get(), &Process::ready_read_standard_output, [this]() {
        auto qmp_output = vm_process->read_all_standard_output();
        mpl::debug(vm_name, "QMP: {}", qmp_output);
        // A message can be split across reads: accumulate the chunks and process only complete
        // lines, keeping any trailing partial line for the next read.
        qmp_pending_output += qmp_output;
        const auto lines = qmp_pending_output.split('\n');
        qmp_pending_output = lines.last();
        for (auto line = lines.cbegin(); line != lines.cend() - 1; ++line)
        {
            if (!line->startsWith('{'))
                continue;

            boost::json::value parsed;
            try
            {
                parsed = boost::json::parse(line->toStdString());
            }
            catch (const boost::system::system_error&) // a complete line can still be garbage
            {
                mpl::warn(vm_name, "unparseable QMP output, skipping line");
                continue;
            }
            auto qmp_object = parsed.as_object();

            if (auto event = qmp_object.if_contains("event"))
            {
                const auto state = fetch_state();
                auto event_str = value_to<std::string>(*event);
                if (event_str == "RESET" && state != State::restarting)
                {
                    mpl::info(vm_name, "VM restarting");
                    on_restart();
                }
                else if (event_str == "POWERDOWN")
                {
                    mpl::info(vm_name, "VM powering down");
                }
                else if (event_str == "SHUTDOWN")
                {
                    mpl::info(vm_name, "VM shut down");
                }
                else if (event_str == "STOP")
                {
                    mpl::info(vm_name, "VM suspending");
                }
                else if (event_str == "RESUME")
                {
                    mpl::info(vm_name, "VM execution resumed");
                    if (state == State::suspending || state == State::running)
                    {
                        vm_process->kill();
                        on_suspend();
                    }
                }
            }
            else if (auto error = qmp_object.if_contains("error"))
            {
                mpl::error(vm_name, "QMP error: {}", value_to<std::string>(error->at("desc")));
            }
            else if (qmp_object.contains("return"))
            {
                qmp_negotiated = true;
            }
        }
    });

    QObject::connect(vm_process.get(), &Process::ready_read_standard_error, [this]() {
        const auto error_buf = vm_process->read_all_standard_error(); // keep alive while using data
        const auto* error_data = error_buf.data();
        save_error_msg(error_data);
        mpl::log_message(mpl::Level::warning, vm_name, error_data);
    });

    QObject::connect(
        vm_process.get(),
        &Process::state_changed,
        [this](QProcess::ProcessState newState) {
            mpl::info(vm_name, "process state changed to {}", utils::qenum_to_string(newState));
        });

    QObject::connect(vm_process.get(),
                     &Process::error_occurred,
                     [this](QProcess::ProcessError error, QString error_string) {
                         // We just kill the process when suspending, so we don't want to print
                         // out any scary error messages for this state
                         if (update_shutdown_status)
                         {
                             const auto log_level = force_shutdown ? mpl::Level::info
                                                                   : mpl::Level::error;
                             const auto error_msg{fmt::format("process error occurred {} {}",
                                                              utils::qenum_to_string(error),
                                                              error_string)};
                             mpl::log_message(log_level, vm_name, error_msg);
                             save_error_msg(error_msg);
                             if (!resume_in_flight) // the resume wait owns the state meanwhile
                                 on_error();
                         }
                     });

    QObject::connect(vm_process.get(), &Process::finished, [this](ProcessState process_state) {
        if (resume_in_flight)
            return; // the resume wait owns the state; its death path handles a died QEMU

        if (process_state.exit_code)
        {
            // QEMU exiting with a non-zero code means it gave up unexpectedly: surface it.
            const auto level = *process_state.exit_code == 0 ? mpl::Level::info : mpl::Level::error;
            mpl::log_message(
                level,
                vm_name,
                fmt::format("process finished with exit code {}", *process_state.exit_code));
        }
        const auto state = fetch_state();
        if (process_state.error)
        {
            if (process_state.error->state == QProcess::Crashed &&
                (state == State::suspending || state == State::suspended))
            {
                // when suspending, we ask Qemu to savevm. Once it confirms that's done, we kill it.
                // Catch the "crash"
                mpl::debug(vm_name, "Suspended VM successfully stopped");
            }
            else
            {
                const auto log_level = force_shutdown ? mpl::Level::info : mpl::Level::error;
                save_error_msg(process_state.error->message.toStdString());
                mpl::log(log_level, vm_name, "error: {}", process_state.error->message);

                // reset force_shutdown so that subsequent errors can be accurately reported
                force_shutdown = false;
            }
        }

        if (update_shutdown_status || state == State::starting)
        {
            on_shutdown();
        }
    });
}

void mp::QemuVirtualMachine::connect_vm_signals()
{
    std::unique_lock lock{vm_signal_mutex};

    if (vm_signals_connected)
        return;

    QObject::connect(
        this,
        &QemuVirtualMachine::on_delete_memory_snapshot,
        this,
        [this] {
            if (!vm_process) // the wait may have queued this before the process went away
                return;

            mpl::debug(vm_name, "Deleted memory snapshot");
            vm_process->write(QByteArray::fromStdString(
                serialize(hmc_to_qmp_json(QString("delvm ") + suspend_tag))));
            is_starting_from_suspend = false;
        },
        Qt::QueuedConnection);

    // The following is the actual code to reset the network via QMP if an IP address is not
    // obtained after starting from suspend.  This will probably be deprecated in the future.
    QObject::connect(
        this,
        &QemuVirtualMachine::on_reset_network,
        this,
        [this] {
            if (!vm_process) // the wait may have queued this before the process went away
                return;

            mpl::debug(vm_name, "Resetting the network");

            auto qmp = qmp_execute_json("set_link");
            qmp["arguments"] = {{"name", "virtio-net-pci.0"}, {"up", false}};
            vm_process->write(QByteArray::fromStdString(serialize(qmp)));

            qmp.at("arguments").at("up") = true;
            vm_process->write(QByteArray::fromStdString(serialize(qmp)));
        },
        Qt::QueuedConnection);

    QObject::connect(
        this,
        &QemuVirtualMachine::on_synchronize_clock,
        this,
        [this]() {
            try
            {
                mpl::debug(vm_name, "Syncing RTC clock");
                ssh_exec("sudo timedatectl set-local-rtc 0 --adjust-system-clock");
            }
            catch (const std::exception& e)
            {
                mpl::warn(vm_name, "Failed to sync clock: {}", e.what());
            }
        },
        Qt::QueuedConnection);

    vm_signals_connected = true;
}

void mp::QemuVirtualMachine::disconnect_vm_signals()
{
    std::unique_lock lock{vm_signal_mutex};

    disconnect(this, &QemuVirtualMachine::on_delete_memory_snapshot, nullptr, nullptr);
    disconnect(this, &QemuVirtualMachine::on_reset_network, nullptr, nullptr);
    disconnect(this, &QemuVirtualMachine::on_synchronize_clock, nullptr, nullptr);

    vm_signals_connected = false;
}

void mp::QemuVirtualMachine::resize_disk_impl(const MemorySize& new_size)
{
    mp::backend::resize_instance_image(new_size, desc.image.image_path);
}

mp::MountHandler::UPtr mp::QemuVirtualMachine::make_native_mount_handler(const std::string& target,
                                                                         const VMMount& mount)
{
    return std::make_unique<QemuMountHandler>(this, &key_provider, target, mount);
}

void mp::QemuVirtualMachine::remove_snapshots_from_backend() const
{
    const QStringList snapshot_tag_list = extract_snapshot_tags(
        backend::snapshot_list_output(desc.image.image_path));

    for (const auto& snapshot_tag : snapshot_tag_list)
    {
        backend::delete_snapshot_from_image(desc.image.image_path, snapshot_tag);
    }
}

mp::QemuVirtualMachine::MountArgs& mp::QemuVirtualMachine::modifiable_mount_args()
{
    return mount_args;
}

auto mp::QemuVirtualMachine::make_specific_snapshot(const std::string& snapshot_name,
                                                    const std::string& comment,
                                                    const std::string& instance_id,
                                                    const VMSpecs& specs,
                                                    std::shared_ptr<Snapshot> parent)
    -> std::shared_ptr<Snapshot>
{
    assert(cached_state() == VirtualMachine::State::stopped); // would need QMP otherwise
    return std::make_shared<QemuSnapshot>(snapshot_name,
                                          comment,
                                          instance_id,
                                          std::move(parent),
                                          specs,
                                          *this,
                                          desc);
}
bool multipass::QemuVirtualMachine::unplugged()
{
    return BaseVirtualMachine::unplugged() || !vm_process || !vm_process->running();
}

auto mp::QemuVirtualMachine::make_specific_snapshot(const QString& filename)
    -> std::shared_ptr<Snapshot>
{
    return std::make_shared<QemuSnapshot>(MP_PLATFORM.qstr_to_path(filename), *this, desc);
}

void mp::QemuVirtualMachine::refresh_start()
{
    if (is_starting_from_suspend)
    {
        // Due to https://github.com/canonical/multipass/issues/2374, the DHCP address is removed
        // from the dnsmasq leases file, so if the daemon restarts while an instance is suspended
        // and then starts the instance, the daemon won't be able to reach the instance since the
        // instance won't refresh it's IP address.  The following will force the instance to refresh
        // by resetting the network at 5 seconds and then every 30 seconds until the start timeout
        // is reached.

        if (std::chrono::steady_clock::now() > network_deadline)
        {
            network_deadline = std::chrono::steady_clock::now() + 30s;
            emit on_reset_network();
        }
    }
}

std::optional<mp::VirtualMachine::State> mp::QemuVirtualMachine::fetch_backend_state()
{
    // QEMU has callbacks that update the state directly
    return std::nullopt;
}
