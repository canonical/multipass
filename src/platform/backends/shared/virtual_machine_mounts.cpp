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

#include "virtual_machine_mounts.h"

#include <multipass/exceptions/mount_exceptions.h>
#include <multipass/exceptions/sshfs_missing_error.h>
#include <multipass/logging/log.h>

#include <cassert>

namespace mp = multipass;
namespace mpl = multipass::logging;

mp::VirtualMachineMounts::VirtualMachineMounts(std::string vm_name,
                                               HandlerFactory make_handler,
                                               Reporter report,
                                               RunningPredicate is_running)
    : vm_name{std::move(vm_name)},
      make_handler{std::move(make_handler)},
      report{std::move(report)},
      is_running{std::move(is_running)}
{
}

void mp::VirtualMachineMounts::load(const MountMap& specs)
{
    const std::lock_guard op_lock{op_mutex};
    assert(entries.empty() && "load() is only for initial population");
    if (!specs.empty())
        mpl::debug(vm_name, "Loading {} mount(s)", specs.size());
    entries = make_entries(specs);
    publish(/*notify=*/entries.size() != specs.size());
}

void mp::VirtualMachineMounts::replace(const MountMap& specs)
{
    const std::lock_guard op_lock{op_mutex};

    const auto removed = retire_obsolete_entries(specs);
    auto created = make_entries(missing_specs(specs));
    if (removed > 0 || !created.empty())
    {
        const auto added = created.size();
        entries.merge(created);
        publish();
        mpl::info(vm_name, "Replaced mounts (removed: {}, added: {})", removed, added);
    }
}

std::size_t mp::VirtualMachineMounts::retire_obsolete_entries(const MountMap& specs)
{
    std::size_t removed = 0;
    for (auto it = entries.begin(); it != entries.end();)
    {
        const auto spec_it = specs.find(it->first);
        const char* reason = spec_it == specs.end()             ? "removed"
                           : spec_it->second != it->second.spec ? "spec changed"
                                                                : nullptr;
        if (reason)
        {
            mpl::debug(vm_name, R"(Retiring mount "{}" ({}))", it->first, reason);
            it = entries.erase(it);
            ++removed;
        }
        else
        {
            ++it;
        }
    }

    return removed;
}

auto mp::VirtualMachineMounts::missing_specs(MountMap requested) const -> MountMap
{
    for (const auto& [target, _] : entries)
        requested.erase(target);
    return requested;
}

void mp::VirtualMachineMounts::unload()
{
    const std::lock_guard op_lock{op_mutex};

    if (!entries.empty())
        mpl::debug(vm_name, "Unloading {} mount(s)", entries.size());
    entries.clear();
    publish(/*notify=*/false);
}

void mp::VirtualMachineMounts::add(const std::string& target,
                                   const VMMount& mount,
                                   ServerVariant server)
{
    const std::lock_guard op_lock{op_mutex};
    if (entries.contains(target))
        throw MountTargetInUseError{target, vm_name};

    auto handler = make_handler(target, mount);
    if (is_running())
    {
        mpl::debug(vm_name, R"(Activating mount "{}" => "{}")", mount.get_source_path(), target);
        try
        {
            handler->activate(server);
        }
        catch (const SSHFSMissingError&)
        {
            mpl::debug(vm_name, R"(Rolling back mount "{}": sshfs is missing)", target);
            throw;
        }
        catch (const std::exception& e)
        {
            mpl::debug(vm_name,
                       R"(Rolling back mount "{}" after activation failure: {})",
                       target,
                       e.what());
            throw MountActivationError{e.what()};
        }
    }
    else
    {
        mpl::debug(vm_name,
                   R"(Adding mount "{}" => "{}" (deferred until instance starts))",
                   mount.get_source_path(),
                   target);
    }

    entries.emplace(target, Entry{mount, std::move(handler)});
    publish();
}

void mp::VirtualMachineMounts::remove(const std::string& target)
{
    const std::lock_guard op_lock{op_mutex};
    const auto it = entries.find(target);
    if (it == entries.end())
        throw MountNotFoundError{target, vm_name};

    it->second.handler->deactivate();
    entries.erase(it);
    publish();
}

std::vector<std::pair<std::string, std::string>> mp::VirtualMachineMounts::remove_all()
{
    const std::lock_guard op_lock{op_mutex};
    std::vector<std::pair<std::string, std::string>> failures;
    auto removed_any = false;

    if (!entries.empty())
        mpl::debug(vm_name, "Removing {} mount(s)", entries.size());

    for (auto it = entries.begin(); it != entries.end();)
    {
        try
        {
            it->second.handler->deactivate();
            it = entries.erase(it);
            removed_any = true;
        }
        catch (const std::exception& e)
        {
            mpl::warn(vm_name,
                      R"(Failed to remove mount "{}" from '{}': {})",
                      it->first,
                      vm_name,
                      e.what());
            failures.emplace_back(it->first, e.what());
            ++it;
        }
    }

    if (removed_any)
        publish();

    return failures;
}

mp::MountActivationResult mp::VirtualMachineMounts::activate_all(ServerVariant server)
{
    const std::lock_guard op_lock{op_mutex};
    MountActivationResult result;

    if (!entries.empty())
        mpl::debug(vm_name, "Activating {} mount(s)", entries.size());

    for (auto it = entries.begin(); it != entries.end();)
    {
        try
        {
            it->second.handler->activate(server);
            ++it;
        }
        catch (const SSHFSMissingError&)
        {
            mpl::warn(vm_name,
                      R"(Stopping mount activation at "{}": sshfs is missing in '{}')",
                      it->first,
                      vm_name);
            result.sshfs_missing = true;
            break;
        }
        catch (const std::exception& e)
        {
            mpl::warn(vm_name,
                      R"(Removing mount "{}" from '{}': {})",
                      it->first,
                      vm_name,
                      e.what());
            result.pruned.emplace_back(it->first, e.what());
            it = entries.erase(it);
        }
    }

    if (!result.pruned.empty())
        publish();

    return result;
}

void mp::VirtualMachineMounts::stop_all()
{
    const std::lock_guard op_lock{op_mutex};
    if (!entries.empty())
        mpl::debug(vm_name, "Stopping {} mount(s)", entries.size());

    for (const auto& [_, entry] : entries)
        entry.handler->deactivate(/*force=*/true);
}

auto mp::VirtualMachineMounts::specs() const -> MountMap
{
    const std::lock_guard lock{specs_mutex};
    return published_specs;
}

bool mp::VirtualMachineMounts::empty() const
{
    const std::lock_guard lock{specs_mutex};
    return published_specs.empty();
}

void mp::VirtualMachineMounts::publish(bool notify)
{
    MountMap next;
    for (const auto& [target, entry] : entries)
        next.emplace(target, entry.spec);

    const std::lock_guard lock{specs_mutex};
    published_specs = std::move(next);
    if (notify)
        report(published_specs);
}

auto mp::VirtualMachineMounts::make_entries(const MountMap& specs) const -> EntryMap
{
    EntryMap created;
    for (const auto& [target, spec] : specs)
    {
        try
        {
            created.emplace(target, Entry{spec, make_handler(target, spec)});
        }
        catch (const std::exception& e)
        {
            mpl::warn(vm_name,
                      R"(Removing mount "{}" => "{}" from '{}': {})",
                      spec.get_source_path(),
                      target,
                      vm_name,
                      e.what());
        }
    }

    return created;
}
