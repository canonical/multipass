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
// All mount operations and report() calls are serialized per VM via op_mutex, which owns the
// mount entries and guarantees that reports arrive in order.
// specs_mutex protects only published_specs and activation_errors, and is never held during
// handler creation, activation, deactivation, destruction, or report(), so specs(), errors(),
// and empty() do not block on slow mounts or persistence and always reflect the last published
// state.
// Callers are expected to coordinate instance start/stop transitions against add() so that
// activate does not race activate_all() or stop_all().
class VirtualMachineMounts : private DisabledCopyMove
{
public:
    using HandlerFactory =
        std::function<MountHandler::UPtr(const std::string& target, const VMMount& mount)>;
    // Must neither throw nor call mutating methods on this
    using Reporter = std::function<void(const VMMountMap& mounts)>;

    VirtualMachineMounts(std::string vm_name, HandlerFactory make_handler, Reporter report);

    // Initial population: creates handlers for the given specs (expects empty). Mounts whose
    // handlers cannot be created are kept with a recorded error and retried on prepare_all() or
    // activate_all().
    void load(const VMMountMap& specs);

    // Retries creating handlers for any entries whose creation previously failed, clearing their
    // error on success or updating it on failure. Backends whose handlers must attach while the
    // instance is stopped (e.g. QEMU native mounts) call this before booting.
    void prepare_all();

    // Replaces the current mounts with the given specs, keeping handlers whose spec is unchanged.
    // Nothing is activated. Reports if the resulting set differs from the previous one.
    void replace(const VMMountMap& specs);

    // Destroys all handlers without reporting.
    void unload();

    void add(const std::string& target, const VMMount& mount, ServerVariant server, bool activate);
    void remove(const std::string& target);
    std::vector<std::pair<std::string, std::string>> remove_all();
    MountActivationResult activate_all(ServerVariant server);
    void stop_all();

    VMMountMap specs() const;
    std::unordered_map<std::string, std::string> errors() const;
    bool empty() const;

private:
    struct Entry
    {
        VMMount spec;
        MountHandler::UPtr handler; // null if creation failed; retried by prepare_all/activate_all
    };
    using EntryMap = std::unordered_map<std::string, Entry>;

    std::size_t retire_obsolete_entries(const VMMountMap& specs);
    std::size_t populate(const VMMountMap& specs);
    void publish(bool notify = true);

    const std::string vm_name;
    const HandlerFactory make_handler;
    const Reporter report;

    // Serializes all mount operations per VM and owns entries; always acquired before specs_mutex.
    std::mutex op_mutex;
    EntryMap entries;
    mutable std::mutex specs_mutex;
    VMMountMap published_specs;
    std::unordered_map<std::string, std::string> activation_errors; // guarded by specs_mutex
};
} // namespace multipass
