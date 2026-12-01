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

#pragma once

#include <multipass/disabled_copy_move.h>
#include <multipass/mount_handler.h>
#include <multipass/server_variant.h>
#include <multipass/virtual_machine.h>
#include <multipass/vm_mount.h>

#include <cstddef>
#include <functional>
#include <mutex>
#include <string>
#include <unordered_map>
#include <utility>
#include <vector>

namespace multipass
{
// Owns an instance's mount specs together with their handlers.
//
// All mount operations are serialized per VM via op_mutex, which owns the handler map.
// specs_mutex protects only published_specs and report() calls, and is never held during
// handler creation, activation, deactivation, or destruction, so specs() and empty() do not
// block on slow mounts and always reflect the last reported state.
// Every change to the set of mounts is published and reported under specs_mutex, so reports
// arrive in order.
// Callers are expected to coordinate instance start/stop transitions against add() so that
// is_running() does not race activate_all() or stop_all(). Since is_running() is called under
// op_mutex, it must not acquire any lock held by callers of activate_all() or stop_all().
class VirtualMachineMounts : private DisabledCopyMove
{
public:
    using MountMap = std::unordered_map<std::string, VMMount>;
    using HandlerFactory =
        std::function<MountHandler::UPtr(const std::string& target, const VMMount& mount)>;
    // Must neither throw nor call back into this
    using Reporter = std::function<void(const MountMap& mounts)>;
    using RunningPredicate = std::function<bool()>;

    VirtualMachineMounts(std::string vm_name,
                         HandlerFactory make_handler,
                         Reporter report,
                         RunningPredicate is_running);

    // Initial population: creates handlers for the given specs (expects empty), dropping (with a
    // warning) those that cannot be created. Reports only if something was dropped.
    void load(const MountMap& specs);

    // Replaces the current mounts with the given specs, keeping handlers whose spec is unchanged.
    // Nothing is activated. Reports if the resulting set differs from the previous one.
    void replace(const MountMap& specs);

    // Destroys all handlers without reporting.
    void unload();

    void add(const std::string& target, const VMMount& mount, ServerVariant server);
    void remove(const std::string& target);
    std::vector<std::pair<std::string, std::string>> remove_all();
    MountActivationResult activate_all(ServerVariant server);
    void stop_all();

    MountMap specs() const;
    bool empty() const;

private:
    struct Entry
    {
        VMMount spec;
        MountHandler::UPtr handler;
    };
    using EntryMap = std::unordered_map<std::string, Entry>;

    std::size_t retire_obsolete_entries(const MountMap& specs);
    MountMap missing_specs(MountMap requested) const;
    void publish(bool notify = true);
    EntryMap make_entries(const MountMap& specs) const;

    const std::string vm_name;
    const HandlerFactory make_handler;
    const Reporter report;
    const RunningPredicate is_running;

    // Serializes all mount operations per VM and owns entries; always acquired before specs_mutex.
    std::mutex op_mutex;
    EntryMap entries;
    mutable std::mutex specs_mutex;
    MountMap published_specs;
};
} // namespace multipass
