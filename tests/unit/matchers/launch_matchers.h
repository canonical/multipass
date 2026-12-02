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

#include <multipass/platform.h>
#include <multipass/rpc/multipass.pb.h>

#include <QFileInfo>
#include <QUrl>

#include <gmock/gmock.h>
#include <gtest/gtest.h>

#include <filesystem>
#include <string>

namespace multipass::test
{

::testing::Matcher<LaunchRequest> LaunchImage(const auto& inner_matcher)
{
    return ::testing::Property(&LaunchRequest::image, inner_matcher);
}

::testing::Matcher<LaunchRequest> LaunchRemoteName(const auto& inner_matcher)
{
    return ::testing::Property(&LaunchRequest::remote_name, inner_matcher);
}

::testing::Matcher<LaunchRequest> LaunchFromAlias(const std::string& alias,
                                                  const std::string& remote)
{
    using namespace ::testing;

    return AllOf(LaunchImage(Eq(alias)), LaunchRemoteName(Eq(remote)));
}

::testing::Matcher<LaunchRequest> LaunchFromFile(const std::filesystem::path& path)
{
    using namespace ::testing;

    const auto matches_path = [path](const std::string& arg) {
        auto url = QUrl{QString::fromStdString(arg)};
        return QFileInfo{url.toLocalFile()} == QFileInfo{MP_PLATFORM.path_to_qstr(path)};
    };

    return AllOf(LaunchImage(AllOf(StartsWith("file"), Truly(matches_path))),
                 LaunchRemoteName(IsEmpty()));
}

::testing::Matcher<LaunchRequest> LaunchFromUrl(const std::string& url)
{
    using namespace ::testing;

    return AllOf(LaunchImage(AllOf(StartsWith("http"), Eq(url))), LaunchRemoteName(Eq("")));
}

} // namespace multipass::test
