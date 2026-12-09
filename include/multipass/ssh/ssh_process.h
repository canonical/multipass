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

#include <chrono>
#include <string>

namespace multipass
{
/**
 * A command executing remotely over SSH.
 *
 * @note Existence of an SSHProcess only means the remote SSH daemon accepted the command; it
 * does not mean execution has started, let alone succeeded (e.g. "command not found" surfaces
 * later, as exit code 127). SSH provides no confirmation of the actual start. Callers needing
 * it must observe the process (e.g. early exit via exit_recognized, or an in-band handshake).
 */
class SSHProcess : private DisabledCopyMove
{
public:
    virtual ~SSHProcess() = default; // TODO should we make a better effort to kill the process?

    /**
     * Check whether the process has finished within the given timeout.
     * @param timeout Maximum time to wait for completion.
     * @return @c true if the process finished and its exit code is available; @c false if that
     *         could not be confirmed within the timeout.
     * @note A @c false return does not guarantee the process is still running — it may simply mean
     *       the exit code was not made available in time.
     * @throws SSHProcessExitError if the exit status cannot be obtained for reasons other than the
     *         timeout.
     */
    virtual bool exit_recognized(
        std::chrono::milliseconds timeout = std::chrono::milliseconds(10)) = 0;

    /**
     * Obtain the exit code of the process, blocking up to the given timeout.
     * @param timeout Maximum time to wait for the exit code.
     * @return The process exit code or, as in a shell, 128 + N if it was killed by signal N (just
     * 128 if the signal is unknown).
     * @throws ExitlessSSHProcessException (or descendant) if the exit code cannot be obtained
     * within the timeout.
     */
    virtual int exit_code(std::chrono::milliseconds timeout = std::chrono::seconds(5)) = 0;

    virtual std::string read_std_output() = 0;
    virtual std::string read_std_error() = 0;
    virtual const std::string& get_cmd() const = 0;

protected:
    SSHProcess() = default;
};
} // namespace multipass
