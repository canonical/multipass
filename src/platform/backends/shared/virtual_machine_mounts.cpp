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
    assert(handlers.empty() && "load() is only for initial population");
    if (!specs.empty())
        mpl::debug(vm_name, "Loading {} mount(s)", specs.size());
    handlers = make_handlers(specs);
    publish(/*notify=*/handlers.size() != specs.size());
}

void mp::VirtualMachineMounts::replace(const MountMap& specs)
{
    const std::lock_guard op_lock{op_mutex};

    const auto removed = retire_obsolete_handlers(specs);
    auto created = make_handlers(missing_specs(specs));
    if (removed > 0 || !created.empty())
    {
        const auto added = created.size();
        handlers.merge(created);
        publish();
        mpl::info(vm_name, "Replaced mounts (removed: {}, added: {})", removed, added);
    }
}

std::size_t mp::VirtualMachineMounts::retire_obsolete_handlers(const MountMap& specs)
{
    return std::erase_if(handlers, [&](const auto& item) {
        const auto& [target, handler] = item;
        const auto spec_it = specs.find(target);
        const char* reason = spec_it == specs.end()                       ? "removed"
                           : spec_it->second != handler->get_mount_spec() ? "spec changed"
                                                                          : nullptr;
        if (reason)
            mpl::debug(vm_name, R"(Retiring mount "{}" ({}))", target, reason);
        return reason != nullptr;
    });
}

auto mp::VirtualMachineMounts::missing_specs(MountMap requested) const -> MountMap
{
    for (const auto& [target, _] : handlers)
        requested.erase(target);
    return requested;
}

void mp::VirtualMachineMounts::unload()
{
    const std::lock_guard op_lock{op_mutex};

    if (!handlers.empty())
        mpl::debug(vm_name, "Unloading {} mount(s)", handlers.size());
    handlers.clear();
    publish(/*notify=*/false);
}

void mp::VirtualMachineMounts::add(const std::string& target,
                                   const VMMount& mount,
                                   ServerVariant server)
{
    const std::lock_guard op_lock{op_mutex};
    if (handlers.contains(target))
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

    handlers.emplace(target, std::move(handler));
    publish();
}

void mp::VirtualMachineMounts::remove(const std::string& target)
{
    const std::lock_guard op_lock{op_mutex};
    const auto it = handlers.find(target);
    if (it == handlers.end())
        throw MountNotFoundError{target, vm_name};

    it->second->deactivate();
    handlers.erase(it);
    publish();
}

std::vector<std::pair<std::string, std::string>> mp::VirtualMachineMounts::remove_all()
{
    const std::lock_guard op_lock{op_mutex};
    std::vector<std::pair<std::string, std::string>> failures;

    if (!handlers.empty())
        mpl::debug(vm_name, "Removing {} mount(s)", handlers.size());

    const auto removed = std::erase_if(handlers, [&](const auto& item) {
        const auto& [target, handler] = item;
        try
        {
            handler->deactivate();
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

    if (!handlers.empty())
        mpl::debug(vm_name, "Activating {} mount(s)", handlers.size());

    for (auto it = handlers.begin(); it != handlers.end();)
    {
        try
        {
            it->second->activate(server);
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
            it = handlers.erase(it);
        }
    }

    if (!result.pruned.empty())
        publish();

    return result;
}

void mp::VirtualMachineMounts::stop_all()
{
    const std::lock_guard op_lock{op_mutex};
    if (!handlers.empty())
        mpl::debug(vm_name, "Stopping {} mount(s)", handlers.size());

    for (const auto& [_, handler] : handlers)
        handler->deactivate(/*force=*/true);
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
    for (const auto& [target, handler] : handlers)
        next.emplace(target, handler->get_mount_spec());

    const std::lock_guard lock{specs_mutex};
    published_specs = std::move(next);
    if (notify)
        report(published_specs);
}

auto mp::VirtualMachineMounts::make_handlers(const MountMap& specs) const -> HandlerMap
{
    HandlerMap created;
    for (const auto& [target, spec] : specs)
    {
        try
        {
            created.emplace(target, make_handler(target, spec));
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
