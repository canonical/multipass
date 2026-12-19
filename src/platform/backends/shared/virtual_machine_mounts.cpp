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
                                               Reporter report)
    : vm_name{std::move(vm_name)}, make_handler{std::move(make_handler)}, report{std::move(report)}
{
}

void mp::VirtualMachineMounts::load(const VMMountMap& specs)
{
    const std::lock_guard op_lock{op_mutex};
    assert(entries.empty() && "load() is only for initial population");
    if (!specs.empty())
        mpl::debug(vm_name, "Loading {} mount(s)", specs.size());
    populate(specs);
    publish(/*notify=*/false);
}

void mp::VirtualMachineMounts::prepare_all()
{
    const std::lock_guard op_lock{op_mutex};
    for (auto& [target, entry] : entries)
    {
        if (entry.handler)
            continue;

        try
        {
            entry.handler = make_handler(target, entry.spec);
            const std::lock_guard lock{specs_mutex};
            activation_errors.erase(target);
        }
        catch (const std::exception& e)
        {
            mpl::warn(vm_name,
                      R"(Failed to prepare mount "{}" => "{}" in '{}': {})",
                      entry.spec.get_source_path(),
                      target,
                      vm_name,
                      e.what());
            const std::lock_guard lock{specs_mutex};
            activation_errors[target] = e.what();
        }
    }
}

void mp::VirtualMachineMounts::replace(const VMMountMap& specs)
{
    const std::lock_guard op_lock{op_mutex};

    const auto removed = retire_obsolete_entries(specs);
    const auto added = populate(specs);
    if (removed > 0 || added > 0)
    {
        publish();
        mpl::info(vm_name, "Replaced mounts (removed: {}, added: {})", removed, added);
    }
}

std::size_t mp::VirtualMachineMounts::retire_obsolete_entries(const VMMountMap& specs)
{
    return std::erase_if(entries, [&](const auto& item) {
        const auto& [target, entry] = item;
        const auto spec_it = specs.find(target);
        const char* reason = spec_it == specs.end()        ? "removed"
                           : spec_it->second != entry.spec ? "spec changed"
                                                           : nullptr;
        if (reason)
        {
            mpl::debug(vm_name, R"(Retiring mount "{}" ({}))", target, reason);
            const std::lock_guard lock{specs_mutex};
            activation_errors.erase(target);
        }
        return reason != nullptr;
    });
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
                                   ServerVariant server,
                                   bool activate)
{
    const std::lock_guard op_lock{op_mutex};
    if (entries.contains(target))
        throw MountTargetInUseError{target, vm_name};

    auto handler = make_handler(target, mount);
    if (activate)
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

    if (it->second.handler)
        it->second.handler->deactivate();
    entries.erase(it);
    publish();
}

std::vector<std::pair<std::string, std::string>> mp::VirtualMachineMounts::remove_all()
{
    const std::lock_guard op_lock{op_mutex};
    std::vector<std::pair<std::string, std::string>> failures;

    if (!entries.empty())
        mpl::debug(vm_name, "Removing {} mount(s)", entries.size());

    const auto removed = std::erase_if(entries, [&](const auto& item) {
        const auto& [target, entry] = item;
        try
        {
            if (entry.handler)
                entry.handler->deactivate();
            return true;
        }
        catch (const std::exception& e)
        {
            mpl::warn(vm_name,
                      R"(Failed to remove mount "{}" from '{}': {})",
                      target,
                      vm_name,
                      e.what());
            failures.emplace_back(target, e.what());
            return false;
        }
    });

    if (removed > 0)
        publish();

    return failures;
}

mp::MountActivationResult mp::VirtualMachineMounts::activate_all(ServerVariant server)
{
    const std::lock_guard op_lock{op_mutex};
    MountActivationResult result;

    if (!entries.empty())
        mpl::debug(vm_name, "Activating {} mount(s)", entries.size());

    for (auto& [target, entry] : entries)
    {
        try
        {
            if (!entry.handler)
                entry.handler = make_handler(target, entry.spec);
            entry.handler->activate(server);
            const std::lock_guard lock{specs_mutex};
            activation_errors.erase(target);
        }
        catch (const SSHFSMissingError&)
        {
            mpl::warn(vm_name,
                      R"(Stopping mount activation at "{}": sshfs is missing in '{}')",
                      target,
                      vm_name);
            result.sshfs_missing = true;
            break;
        }
        catch (const std::exception& e)
        {
            mpl::warn(vm_name,
                      R"(Failed to activate mount "{}" in '{}': {})",
                      target,
                      vm_name,
                      e.what());
            result.failed.emplace_back(target, e.what());
            const std::lock_guard lock{specs_mutex};
            activation_errors[target] = e.what();
        }
    }

    return result;
}

void mp::VirtualMachineMounts::stop_all()
{
    const std::lock_guard op_lock{op_mutex};
    if (!entries.empty())
        mpl::debug(vm_name, "Stopping {} mount(s)", entries.size());

    for (const auto& [_, entry] : entries)
        if (entry.handler)
            entry.handler->deactivate(/*force=*/true);

    const std::lock_guard lock{specs_mutex};
    activation_errors.clear();
}

mp::VMMountMap mp::VirtualMachineMounts::specs() const
{
    const std::lock_guard lock{specs_mutex};
    return published_specs;
}

std::unordered_map<std::string, std::string> mp::VirtualMachineMounts::errors() const
{
    const std::lock_guard lock{specs_mutex};
    return activation_errors;
}

bool mp::VirtualMachineMounts::empty() const
{
    const std::lock_guard lock{specs_mutex};
    return published_specs.empty();
}

void mp::VirtualMachineMounts::publish(bool notify)
{
    VMMountMap next;
    for (const auto& [target, entry] : entries)
        next.emplace(target, entry.spec);

    {
        const std::lock_guard lock{specs_mutex};
        published_specs = std::move(next);
        std::erase_if(activation_errors,
                      [this](const auto& item) { return !entries.contains(item.first); });
    }

    if (notify)
        report(published_specs);
}

std::size_t mp::VirtualMachineMounts::populate(const VMMountMap& specs)
{
    std::size_t added = 0;
    for (const auto& [target, spec] : specs)
    {
        if (entries.contains(target))
            continue;

        MountHandler::UPtr handler;
        try
        {
            handler = make_handler(target, spec);
        }
        catch (const std::exception& e)
        {
            mpl::warn(vm_name,
                      R"(Failed to load mount "{}" => "{}" in '{}': {})",
                      spec.get_source_path(),
                      target,
                      vm_name,
                      e.what());
            const std::lock_guard lock{specs_mutex};
            activation_errors[target] = e.what();
        }

        entries.emplace(target, Entry{spec, std::move(handler)});
        ++added;
    }

    return added;
}
