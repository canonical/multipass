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

#include "common.h"
#include "file_operations.h"
#include "mock_file_ops.h"
#include "mock_openssl_syscalls.h"
#include "mock_ssh_process.h"
#include "temp_dir.h"
#include "temp_file.h"

#include <multipass/exceptions/ssh_exception.h>
#include <multipass/format.h>
#include <multipass/utils.h>
#include <multipass/vm_image_vault.h>

#include <yaml-cpp/yaml.h>

#include <QRegularExpression>

#include <gtest/gtest-death-test.h>

#include <sstream>
#include <string>
#include <tuple>

namespace mp = multipass;
namespace mpt = multipass::test;
namespace mpu = mp::utils;

using namespace testing;

namespace
{
std::string file_contents{"line 1 of file contents\nline 2\n"};

void check_file_contents(QFile& checked_file, const std::string& checked_contents)
{
    ASSERT_TRUE(checked_file.open(QIODevice::ReadOnly | QIODevice::Text));

    QString actual_contents;

    while (!checked_file.atEnd())
        actual_contents += checked_file.readLine();

    checked_file.close();

    ASSERT_EQ(checked_contents, actual_contents.toStdString());
}
} // namespace

TEST(Utils, hostnameBeginsWithLetterIsValid)
{
    EXPECT_TRUE(mp::utils::valid_hostname("foo"));
}

TEST(Utils, hostnameSingleLetterIsValid)
{
    EXPECT_TRUE(mp::utils::valid_hostname("f"));
}

TEST(Utils, hostnameContainsDigitIsValid)
{
    EXPECT_TRUE(mp::utils::valid_hostname("foo1"));
}

TEST(Utils, hostnameContainsHyphenIsValid)
{
    EXPECT_TRUE(mp::utils::valid_hostname("foo-bar"));
}

TEST(Utils, hostnameBeginsWithDigitIsInvalid)
{
    EXPECT_FALSE(mp::utils::valid_hostname("1foo"));
}

TEST(Utils, hostnameSingleDigitIsInvalid)
{
    EXPECT_FALSE(mp::utils::valid_hostname("1"));
}

TEST(Utils, hostnameContainsUnderscoreIsInvalid)
{
    EXPECT_FALSE(mp::utils::valid_hostname("foo_bar"));
}

TEST(Utils, hostnameContainsSpecialCharacterIsInvalid)
{
    EXPECT_FALSE(mp::utils::valid_hostname("foo!"));
}

TEST(Utils, pathRootInvalid)
{
    EXPECT_TRUE(MP_UTILS.invalid_target_path(QString("/")));
}

TEST(Utils, pathRootFooValid)
{
    EXPECT_FALSE(MP_UTILS.invalid_target_path(QString("/foo")));
}

TEST(Utils, pathDevInvalid)
{
    EXPECT_TRUE(MP_UTILS.invalid_target_path(QString("/dev")));
    EXPECT_TRUE(MP_UTILS.invalid_target_path(QString("/dev/foo")));
}

TEST(Utils, pathDevpathValid)
{
    EXPECT_FALSE(MP_UTILS.invalid_target_path(QString("/devpath")));
    EXPECT_FALSE(MP_UTILS.invalid_target_path(QString("/devpath/foo")));
}

TEST(Utils, pathProcInvalid)
{
    EXPECT_TRUE(MP_UTILS.invalid_target_path(QString("/proc")));
    EXPECT_TRUE(MP_UTILS.invalid_target_path(QString("/proc/foo")));
}

TEST(Utils, pathSysInvalid)
{
    EXPECT_TRUE(MP_UTILS.invalid_target_path(QString("/sys")));
    EXPECT_TRUE(MP_UTILS.invalid_target_path(QString("/sys/foo")));
}

TEST(Utils, pathHomeProperInvalid)
{
    EXPECT_TRUE(MP_UTILS.invalid_target_path(QString("/home")));
}

TEST(Utils, pathHomeUbuntuInvalid)
{
    EXPECT_TRUE(MP_UTILS.invalid_target_path(QString("/home/ubuntu")));
}

TEST(Utils, pathHomeFooValid)
{
    EXPECT_FALSE(MP_UTILS.invalid_target_path(QString("/home/foo")));
}

TEST(Utils, pathHomeUbuntuFooValid)
{
    EXPECT_FALSE(MP_UTILS.invalid_target_path(QString("/home/ubuntu/foo")));
}

TEST(Utils, makeFileWithContentWorks)
{
    mpt::TempDir temp_dir;
    QString file_name = temp_dir.path() + "/test-file";

    EXPECT_NO_THROW(MP_UTILS.make_file_with_content(file_name.toStdString(), file_contents));

    QFile checked_file(file_name);
    check_file_contents(checked_file, file_contents);
}

TEST(Utils, makeFileWithContentDoesNotOverwrite)
{
    mpt::TempDir temp_dir;
    QString file_name = temp_dir.path() + "/test-file";

    EXPECT_NO_THROW(MP_UTILS.make_file_with_content(file_name.toStdString(), file_contents));

    QFile checked_file(file_name);
    check_file_contents(checked_file, file_contents);

    MP_EXPECT_THROW_THAT(MP_UTILS.make_file_with_content(file_name.toStdString(), "other stuff\n"),
                         std::runtime_error,
                         mpt::match_what(HasSubstr("already exists")));

    check_file_contents(checked_file, file_contents);
}

TEST(Utils, makeFileWithContentOverwritesWhenAsked)
{
    mpt::TempDir temp_dir;
    QString file_name = temp_dir.path() + "/test-file";

    EXPECT_NO_THROW(MP_UTILS.make_file_with_content(file_name.toStdString(), file_contents));

    QFile checked_file(file_name);
    check_file_contents(checked_file, file_contents);

    EXPECT_NO_THROW(
        MP_UTILS.make_file_with_content(file_name.toStdString(), "other stuff\n", true));

    check_file_contents(checked_file, "other stuff\n");
}

TEST(Utils, makeFileWithContentCreatesPath)
{
    mpt::TempDir temp_dir;
    QString file_name = temp_dir.path() + "/new_dir/test-file";

    EXPECT_NO_THROW(MP_UTILS.make_file_with_content(file_name.toStdString(), file_contents));

    QFile checked_file(file_name);
    check_file_contents(checked_file, file_contents);
}

TEST(Utils, makeFileWithContentFailsIfPathCannotBeCreated)
{
    std::string file_name{"some_dir/test-file"};

    auto [mock_file_ops, guard] = mpt::MockFileOps::inject();

    EXPECT_CALL(*mock_file_ops, exists(A<const QFile&>())).WillOnce(Return(false));
    EXPECT_CALL(*mock_file_ops, mkpath(_, _)).WillOnce(Return(false));

    MP_EXPECT_THROW_THAT(MP_UTILS.make_file_with_content(file_name, file_contents),
                         std::runtime_error,
                         mpt::match_what(HasSubstr("failed to create dir")));
}

TEST(Utils, makeFileWithContentFailsIfFileCannotBeCreated)
{
    std::string file_name{"some_dir/test-file"};

    auto [mock_file_ops, guard] = mpt::MockFileOps::inject();

    EXPECT_CALL(*mock_file_ops, exists(A<const QFile&>())).WillOnce(Return(false));
    EXPECT_CALL(*mock_file_ops, mkpath(_, _)).WillOnce(Return(true));
    EXPECT_CALL(*mock_file_ops, open(_, _)).WillOnce(Return(false));

    MP_EXPECT_THROW_THAT(MP_UTILS.make_file_with_content(file_name, file_contents),
                         std::runtime_error,
                         mpt::match_what(HasSubstr("failed to open file")));
}

TEST(Utils, makeFileWithContentThrowsOnWriteError)
{
    std::string file_name{"some_dir/test-file"};

    auto [mock_file_ops, guard] = mpt::MockFileOps::inject();

    EXPECT_CALL(*mock_file_ops, exists(A<const QFile&>())).WillOnce(Return(false));
    EXPECT_CALL(*mock_file_ops, mkpath(_, _)).WillOnce(Return(true));
    EXPECT_CALL(*mock_file_ops, open(_, _)).WillOnce(Return(true));
    EXPECT_CALL(*mock_file_ops, write(A<QIODevice&>(), _, _)).WillOnce(Return(747));

    MP_EXPECT_THROW_THAT(MP_UTILS.make_file_with_content(file_name, file_contents),
                         std::runtime_error,
                         mpt::match_what(HasSubstr("failed to write to file")));
}

TEST(Utils, makeFileWithContentThrowsOnFailureToFlush)
{
    std::string file_name{"some_dir/test-file"};

    auto [mock_file_ops, guard] = mpt::MockFileOps::inject();

    EXPECT_CALL(*mock_file_ops, exists(A<const QFile&>())).WillOnce(Return(false));
    EXPECT_CALL(*mock_file_ops, mkpath(_, _)).WillOnce(Return(true));
    EXPECT_CALL(*mock_file_ops, open(_, _)).WillOnce(Return(true));
    EXPECT_CALL(*mock_file_ops, write(A<QIODevice&>(), _, _))
        .WillOnce(Return(file_contents.size()));
    EXPECT_CALL(*mock_file_ops, flush(A<QFileDevice&>())).WillOnce(Return(false));

    MP_EXPECT_THROW_THAT(MP_UTILS.make_file_with_content(file_name, file_contents),
                         std::runtime_error,
                         mpt::match_what(HasSubstr("failed to flush file")));
}

TEST(Utils, expectedScryptHashReturned)
{
    const auto passphrase = MP_UTILS.generate_scrypt_hash_for("passphrase");

    EXPECT_EQ(passphrase,
              "f28cb995d91eed8064674766f28e468aae8065b2cf02af556c857dd77de2d2476f3830fd02147f3e3503"
              "7a1812df"
              "0d0d0934fa677be585269fee5358d5c70758");
}

TEST(Utils, generateScryptHashErrorThrows)
{
    REPLACE(EVP_PBE_scrypt, [](auto...) { return 0; });

    MP_EXPECT_THROW_THAT(MP_UTILS.generate_scrypt_hash_for("passphrase"),
                         std::runtime_error,
                         mpt::match_what(StrEq("Cannot generate passphrase hash")));
}

TEST(Utils, toCmdReturnsEmptyStringOnEmptyInput)
{
    std::vector<std::string> args{};
    auto output = mp::utils::to_cmd(args, mp::utils::QuoteType::quote_every_arg);
    EXPECT_THAT(output, ::testing::StrEq(""));
}

TEST(Utils, toCmdOutputAreNotEscapedWithNoQuotes)
{
    std::vector<std::string> args{"hello", "world"};
    auto output = mp::utils::to_cmd(args, mp::utils::QuoteType::no_quotes);
    EXPECT_THAT(output, ::testing::StrEq("hello world"));
}

TEST(Utils, toCmdArgumentsAreNotEscapedIfNotNeeded)
{
    std::vector<std::string> args{"hello", "world"};
    auto output = mp::utils::to_cmd(args, mp::utils::QuoteType::quote_every_arg);
    EXPECT_THAT(output, ::testing::StrEq("hello world"));
}

TEST(Utils, toCmdArgumentsWithSingleQuotesAreEscaped)
{
    std::vector<std::string> args{"it's", "me"};
    auto output = mp::utils::to_cmd(args, mp::utils::QuoteType::quote_every_arg);
    EXPECT_THAT(output, ::testing::StrEq("it\\'s me"));
}

TEST(Utils, toCmdArgumentsWithDoubleQuotesAreEscaped)
{
    std::vector<std::string> args{"they", "said", "\"please\""};
    auto output = mp::utils::to_cmd(args, mp::utils::QuoteType::quote_every_arg);
    EXPECT_THAT(output, ::testing::StrEq("they said \\\"please\\\""));
}

// clang-format off
template <typename Func, typename... ExtraArgs>
concept expected_trim_traits =
    std::same_as<std::invoke_result_t<Func, std::string&, ExtraArgs...>, std::string&> &&
    std::same_as<std::invoke_result_t<Func, std::string&&, ExtraArgs...>, std::string> &&
    std::same_as<std::invoke_result_t<Func, std::string, ExtraArgs...>, std::string> &&
    !std::is_invocable_v<Func, const std::string&, ExtraArgs...>;

// https://www.open-std.org/jtc1/sc22/wg21/docs/papers/2017/p0834r0.html
#define LIFT(func) []<typename ...T>(T&&... a)      \
    noexcept(noexcept(func(std::forward<T>(a)...))) \
    -> decltype(func(std::forward<T>(a)...))        \
    { return func(std::forward<T>(a)...); }
// clang-format on

static_assert(expected_trim_traits<decltype(LIFT(mp::utils::trim)), decltype(::isspace)&>);
static_assert(expected_trim_traits<decltype(LIFT(mp::utils::trim))>);
static_assert(expected_trim_traits<decltype(LIFT(mp::utils::trim_begin)), decltype(::isspace)&>);
static_assert(expected_trim_traits<decltype(LIFT(mp::utils::trim_begin))>);
static_assert(expected_trim_traits<decltype(LIFT(mp::utils::trim_end)), decltype(::isspace)&>);
static_assert(expected_trim_traits<decltype(LIFT(mp::utils::trim_end))>);

struct TestTrimUtilities : public Test
{
    std::string s{"\n \f \n \r \t   \vI'm a great\n\t string \n \f \n \r \t   \v"};
};

TEST_F(TestTrimUtilities, trimEndActuallyTrimsEnd)
{
    mp::utils::trim_end(s);

    EXPECT_THAT(s, ::testing::StrEq("\n \f \n \r \t   \vI'm a great\n\t string"));
}

TEST_F(TestTrimUtilities, trimBeginActuallyTrimsTheBeginning)
{
    mp::utils::trim_begin(s);

    EXPECT_EQ(s, "I'm a great\n\t string \n \f \n \r \t   \v");
}

TEST_F(TestTrimUtilities, trimActuallyTrims)
{
    mp::utils::trim(s);

    EXPECT_EQ(s, "I'm a great\n\t string");
}

TEST_F(TestTrimUtilities, trimAcceptsCustomFilter)
{
    mp::utils::trim(s, [](unsigned char c) { return c == '\n' || c == '\v'; });

    EXPECT_EQ(s, " \f \n \r \t   \vI'm a great\n\t string \n \f \n \r \t   ");
}

TEST(Utils, trimNewlineWorks)
{
    std::string s{"correct\n"};
    mp::utils::trim_newline(s);

    EXPECT_THAT(s, ::testing::StrEq("correct"));
}

TEST(Utils, trimNewlineAssertionWorks)
{
    std::string s{"wrong"};
    // https://google.github.io/googletest/advanced.html#regular-expression-syntax
    ASSERT_DEBUG_DEATH(mp::utils::trim_newline(s), "ssert");
}

TEST_F(TestTrimUtilities, trimRvalue)
{
    auto result = mp::utils::trim_end(std::move(s));
    EXPECT_THAT(result, ::testing::StrEq("\n \f \n \r \t   \vI'm a great\n\t string"));
}

TEST_F(TestTrimUtilities, trimPrvalue)
{
    auto result = mp::utils::trim_end(std::string{s});
    EXPECT_THAT(result, ::testing::StrEq("\n \f \n \r \t   \vI'm a great\n\t string"));
}

TEST(Utils, escapeForShellActuallyEscapes)
{
    std::string s{"I've got \"quotes\""};
    auto res = mp::utils::escape_for_shell(s);
    EXPECT_THAT(res, ::testing::StrEq("I\\'ve\\ got\\ \\\"quotes\\\""));
}

TEST(Utils, escapeForShellQuotesNewlines)
{
    std::string s{"I've got\nnewlines"};
    auto res = mp::utils::escape_for_shell(s);
    EXPECT_THAT(res, ::testing::StrEq("I\\'ve\\ got\"\n\"newlines"));
}

TEST(Utils, escapeForShellQuotesEmptyString)
{
    std::string s{""};
    auto res = mp::utils::escape_for_shell(s);
    EXPECT_THAT(res, ::testing::StrEq("''"));
}

TEST(Utils, checkIstartswithComparesCaseInsensitively)
{
    constexpr std::string_view expected_pfx = "tHe hObBit$";
    constexpr std::string_view content = "ThE HOBbIT$ aRe gOiNg to 1s3ng4rd!";
    EXPECT_TRUE(mp::utils::istarts_with(content, expected_pfx));
}

TEST(Utils, tryActionActuallyTimesOut)
{
    bool on_timeout_called{false};
    auto on_timeout = [&on_timeout_called] { on_timeout_called = true; };
    auto retry_action = [] { return mp::utils::TimeoutAction::retry; };
    mp::utils::try_action_for(on_timeout, std::chrono::milliseconds(1), retry_action);

    EXPECT_TRUE(on_timeout_called);
}

TEST(Utils, tryActionDoesNotTimeout)
{
    bool on_timeout_called{false};
    auto on_timeout = [&on_timeout_called] { on_timeout_called = true; };

    bool action_called{false};
    auto successful_action = [&action_called] {
        action_called = true;
        return mp::utils::TimeoutAction::done;
    };
    mp::utils::try_action_for(on_timeout, std::chrono::seconds(1), successful_action);

    EXPECT_FALSE(on_timeout_called);
    EXPECT_TRUE(action_called);
}

enum class UuidMode
{
    Random,
    Seeded
};

class UtilsUuidTest : public ::testing::TestWithParam<UuidMode>
{
protected:
    std::string make() const
    {
        return GetParam() == UuidMode::Seeded ? mp::utils::make_uuid("test-seed")
                                              : mp::utils::make_uuid();
    }
};

TEST_P(UtilsUuidTest, hasCorrectLength)
{
    EXPECT_EQ(make().size(), 36);
}

TEST_P(UtilsUuidTest, hasCorrectFormat)
{
    auto uuid = make();
    EXPECT_EQ(uuid[8], '-');
    EXPECT_EQ(uuid[13], '-');
    EXPECT_EQ(uuid[18], '-');
    EXPECT_EQ(uuid[23], '-');
}

TEST_P(UtilsUuidTest, containsOnlyValidChars)
{
    EXPECT_TRUE(std::ranges::all_of(make(), [](char c) { return std::isxdigit(c) || c == '-'; }));
}

TEST_P(UtilsUuidTest, hasNoCurlyBrackets)
{
    EXPECT_FALSE(std::ranges::any_of(make(), [](char c) { return c == '{' || c == '}'; }));
}

TEST_P(UtilsUuidTest, uuidIsLowercase)
{
    EXPECT_FALSE(std::ranges::any_of(make(), [](char c) { return std::isupper(c); }));
}

TEST_P(UtilsUuidTest, uuidHasCorrectSegmentLengths)
{

    auto uuid = make();
    std::istringstream ss{uuid};
    std::string segment;
    std::vector<std::size_t> lengths;
    while (std::getline(ss, segment, '-'))
        lengths.push_back(segment.size());
    EXPECT_EQ(lengths, (std::vector<std::size_t>{8, 4, 4, 4, 12}));
}

TEST_P(UtilsUuidTest, hasCorrectVariant)
{
    auto c = make()[19];
    EXPECT_TRUE(c == '8' || c == '9' || c == 'a' || c == 'b');
}

INSTANTIATE_TEST_SUITE_P(Utils,
                         UtilsUuidTest,
                         ::testing::Values(UuidMode::Random, UuidMode::Seeded),
                         [](const auto& info) {
                             return info.param == UuidMode::Random ? "Random" : "Seeded";
                         });

TEST(Utils, uuidNoArgCallDiffers)
{
    const auto a = mpu::make_uuid(), b = mpu::make_uuid();
    EXPECT_NE(a, b);
}

struct ExpectedUuid
{
    std::string seed;
    std::string expected;
};

class UtilsUuidStabilityTest : public ::testing::TestWithParam<ExpectedUuid>
{
};

TEST_P(UtilsUuidStabilityTest, matchesExpected)
{
    EXPECT_EQ(mp::utils::make_uuid(GetParam().seed), GetParam().expected);
}

static const auto kExpectedUuids = [] {
    std::vector<ExpectedUuid> v;
    v.push_back({"a", "0531103a-d8fc-3dd4-b972-d98e4750994e"});
    v.push_back({"test-seed", "3fae61b3-c9cd-3864-ae38-42d76ba1c945"});
    v.push_back({std::string(1024, 'x'), "f6632ff7-4921-3ae9-b5c3-f00a6405fbe0"});
    v.push_back({"", "4ae71336-e44b-39bf-b9d2-752e234818a5"});
    v.push_back({" ", "afd59108-0604-321a-a47f-566712b593c7"});
    v.push_back({"émojis-🎉-and-ünïcödé", "5f9e7aa4-3969-3b38-85d6-15e2b8571a7e"});
    v.push_back({std::string("\0\0\0", 3), "0e6bce68-99fa-3841-b790-24afbdf7db1d"});
    v.push_back({"seed/with\\special!@#$%^&*()chars", "7afd6117-1ac8-3bc3-9cb5-3a4d61067dab"});
    return v;
}();

static std::string stabilityTestName(const ::testing::TestParamInfo<ExpectedUuid>& info)
{
    static const char* names[] = {"SingleChar",
                                  "Typical",
                                  "Long",
                                  "Empty",
                                  "Whitespace",
                                  "Unicode",
                                  "EmbeddedNulls",
                                  "SpecialChars"};
    return names[info.index];
}

INSTANTIATE_TEST_SUITE_P(Utils,
                         UtilsUuidStabilityTest,
                         ::testing::ValuesIn(kExpectedUuids),
                         stabilityTestName);

TEST(Utils, contentsOfActuallyReadsContents)
{
    mpt::TempDir temp_dir;
    auto file_name = temp_dir.path() + "/test-file";
    std::string expected_content{"just a bit of test content here"};
    mpt::make_file_with_content(file_name, expected_content);

    auto content = mp::utils::contents_of(file_name);
    EXPECT_THAT(content, StrEq(expected_content));
}

TEST(Utils, contentsOfThrowsOnMissingFile)
{
    EXPECT_THROW(mp::utils::contents_of("this-file-does-not-exist"), std::runtime_error);
}

TEST(Utils, contentsOfEmptyContentsOnEmptyFile)
{
    mpt::TempDir temp_dir;
    auto file_name = temp_dir.path() + "/empty_test_file";
    mpt::make_file_with_content(file_name, "");

    auto content = mp::utils::contents_of(file_name);
    EXPECT_TRUE(content.empty());
}

TEST(Utils, splitReturnsTokenList)
{
    std::vector<std::string> expected_tokens;
    expected_tokens.push_back("Hello");
    expected_tokens.push_back("World");
    expected_tokens.push_back("Bye!");

    const std::string delimiter{":"};

    std::stringstream content;
    for (const auto& token : expected_tokens)
    {
        content << token;
        content << delimiter;
    }

    const auto tokens = mp::utils::split(content.str(), delimiter);
    EXPECT_THAT(tokens, ContainerEq(expected_tokens));
}

TEST(Utils, splitReturnsOneTokenIfNoDelimiter)
{
    const std::string content{"no delimiter here"};
    const std::string delimiter{":"};

    const auto tokens = mp::utils::split(content, delimiter);
    ASSERT_THAT(tokens.size(), Eq(1u));

    EXPECT_THAT(tokens[0], StrEq(content));
}

TEST(Utils, splitEmptyStringBehavior)
{
    EXPECT_THAT(mp::utils::split("", ","), ElementsAre(""));
    EXPECT_THAT(mp::utils::split("", ",", mp::utils::SplitBehavior::skip_empty), IsEmpty());
}

TEST(Utils, splitSkipEmptyDropsEmptyTokens)
{
    EXPECT_THAT(mp::utils::split(",a,,b,", ",", mp::utils::SplitBehavior::keep_empty),
                ElementsAre("", "a", "", "b"));
    EXPECT_THAT(mp::utils::split(",a,,b,", ",", mp::utils::SplitBehavior::skip_empty),
                ElementsAre("a", "b"));
    EXPECT_THAT(mp::utils::split(",,,", ",", mp::utils::SplitBehavior::skip_empty), IsEmpty());
}

TEST(Utils, validMacAddressWorks)
{
    EXPECT_TRUE(mp::utils::valid_mac_address("00:11:22:33:44:55"));
    EXPECT_TRUE(mp::utils::valid_mac_address("aa:bb:cc:dd:ee:ff"));
    EXPECT_TRUE(mp::utils::valid_mac_address("AA:BB:CC:DD:EE:FF"));
    EXPECT_TRUE(mp::utils::valid_mac_address("52:54:00:dd:ee:ff"));
    EXPECT_TRUE(mp::utils::valid_mac_address("52:54:00:AB:CD:EF"));
    EXPECT_FALSE(mp::utils::valid_mac_address("01:23:45:67:89:AG"));
    EXPECT_FALSE(mp::utils::valid_mac_address("012345678901"));
    EXPECT_FALSE(mp::utils::valid_mac_address("1:23:45:65:89:ab"));
    EXPECT_FALSE(mp::utils::valid_mac_address("aa-bb-cc-dd-ee-ff"));
    EXPECT_FALSE(mp::utils::valid_mac_address("aa:bb:cc:dd:ee:ff:"));
    EXPECT_FALSE(mp::utils::valid_mac_address(":aa:bb:cc:dd:ee:ff"));
}

TEST(Utils, hasOnlyDigitsWorks)
{
    EXPECT_FALSE(mp::utils::has_only_digits("124ft:,"));
    EXPECT_TRUE(mp::utils::has_only_digits("0123456789"));
    EXPECT_FALSE(mp::utils::has_only_digits("0123456789:'`'"));
}

TEST(Utils, randomBytesReturnCorrectSize)
{
    EXPECT_THAT(MP_UTILS.random_bytes(4), SizeIs(4));
}

TEST(Utils, validateServerAddressThrowsOnInvalidAddress)
{
    EXPECT_THROW(mp::utils::validate_server_address("unix"), std::runtime_error);
    EXPECT_THROW(mp::utils::validate_server_address("unix:"), std::runtime_error);
    EXPECT_THROW(mp::utils::validate_server_address("test:test"), std::runtime_error);
    EXPECT_THROW(mp::utils::validate_server_address(""), std::runtime_error);
}

TEST(Utils, validateServerAddressDoesNotThrowOnGoodAddress)
{
    EXPECT_NO_THROW(mp::utils::validate_server_address("unix:/tmp/a_socket"));
    EXPECT_NO_THROW(mp::utils::validate_server_address("test-server.net:123"));
}

TEST(Utils, noSubdirectoryReturnsSamePath)
{
    mp::Path original_path{"/tmp/foo"};
    QString empty_subdir{};

    EXPECT_THAT(mp::utils::backend_directory_path(original_path, empty_subdir), Eq(original_path));
}

TEST(Utils, subdirectoryReturnsNewPath)
{
    mp::Path original_path{"/tmp/foo"};
    QString subdir{"bar"};

    EXPECT_THAT(mp::utils::backend_directory_path(original_path, subdir),
                Eq(mp::Path{"/tmp/foo/bar"}));
}

TEST(Utils, vmRunningReturnsTrue)
{
    mp::VirtualMachine::State state = mp::VirtualMachine::State::running;

    EXPECT_TRUE(MP_UTILS.is_running(state));
}

TEST(Utils, vmDelayedShutdownReturnsTrue)
{
    mp::VirtualMachine::State state = mp::VirtualMachine::State::delayed_shutdown;

    EXPECT_TRUE(MP_UTILS.is_running(state));
}

TEST(Utils, vmStoppedReturnsFalse)
{
    mp::VirtualMachine::State state = mp::VirtualMachine::State::stopped;

    EXPECT_FALSE(MP_UTILS.is_running(state));
}

TEST(Utils, absentConfigFileAndDirAreCreated)
{
    mpt::TempDir temp_dir;
    const QString config_file_path{QString("%1/config_dir/config").arg(temp_dir.path())};

    mp::utils::check_and_create_config_file(config_file_path);

    EXPECT_TRUE(QFile::exists(config_file_path));
}

TEST(Utils, existingConfigFileIsUntouched)
{
    mpt::TempFile config_file;
    QFileInfo config_file_info{config_file.name()};

    auto original_last_modified = config_file_info.lastModified();

    mp::utils::check_and_create_config_file(config_file.name());

    auto new_last_modified = config_file_info.lastModified();

    EXPECT_THAT(new_last_modified, Eq(original_last_modified));
}

TEST(Utils, lineMatcherReturnsExpectedLine)
{
    std::string data{"LD_LIBRARY_PATH=/foo/lib\nSNAP=/foo/bin\nDATA=/bar/baz\n"};
    std::string matcher{"SNAP="};

    auto snap_data = mp::utils::match_line_for(data, matcher);

    EXPECT_THAT(snap_data, Eq("SNAP=/foo/bin"));
}

TEST(Utils, lineMatcherNoMatchReturnsEmptyString)
{
    std::string data{"LD_LIBRARY_PATH=/foo/lib\nSNAP=/foo/bin\nDATA=/bar/baz\n"};
    std::string matcher{"FOO="};

    auto snap_data = mp::utils::match_line_for(data, matcher);

    EXPECT_TRUE(snap_data.empty());
}

TEST(Utils, makeDirCreatesCorrectDir)
{
    mpt::TempDir temp_dir;
    QString new_dir{"foo"};

    auto new_path = MP_UTILS.make_dir(QDir(temp_dir.path()), new_dir);

    EXPECT_TRUE(QFile::exists(new_path));
    EXPECT_EQ(new_path, temp_dir.path() + "/" + new_dir);
}

TEST(Utils, makeDirWithNoNewDir)
{
    mpt::TempDir temp_dir;

    auto new_path = MP_UTILS.make_dir(QDir(temp_dir.path()), "");

    EXPECT_TRUE(QFile::exists(new_path));
    EXPECT_EQ(new_path, temp_dir.path());
}

TEST(Utils, checkFilesystemBytesAvailableReturnsNonNegative)
{
    mpt::TempDir temp_dir;

    auto bytes_available = MP_UTILS.filesystem_bytes_available(temp_dir.path());

    EXPECT_GE(bytes_available, 0);
}

using PathPairParam = std::tuple<std::filesystem::path, std::filesystem::path>;

class NormalizePathTest : public TestWithParam<PathPairParam>
{
};

TEST_P(NormalizePathTest, normalizesPathCorrectly)
{
    const auto& [input, expected_output] = GetParam();

    auto result = mpu::normalize_path(input);
    EXPECT_EQ(result, expected_output);
}

TEST_P(NormalizePathTest, normalizesStringCorrectly)
{
    const auto& [input, expected_output] = GetParam();

    // This is like normalizing path objects, but the output is always in generic ("/") form.
    auto result = mpu::normalize_path(input.string());
    EXPECT_EQ(result, expected_output.generic_string());
}

std::vector<PathPairParam> normalize_path_values = {
    {"", ""},
    {".", "."},
    {"..", ".."},
    {"../", ".."},
    {"../.", ".."},
    {"../..", "../.."},
    {"../../", "../.."},
    {".././..", "../.."},
    {"Documents", "Documents"},
    {"Documents/", "Documents"},
    {"Documents/.", "Documents"},
    {"Documents/..", "."},
    {"Documents/../", "."},
    {"folder/../other", "other"},
    {"/home/user/Desktop", "/home/user/Desktop"},
    {"/home/user/Desktop/", "/home/user/Desktop"},
    {"/", "/"},
    {"/.", "/"},
    {"/folder/..", "/"},
    {"/folder/subfolder/..", "/folder"},
    {"/folder/../other", "/other"},
#ifdef MULTIPASS_PLATFORM_WINDOWS
    {R"(Documents\)", "Documents"},
    {R"(folder\..\other)", "other"},
    {R"(C:\Users\user\Documents)", R"(C:\Users\user\Documents)"},
    {R"(C:\Users\user\Documents\)", R"(C:\Users\user\Documents)"},
    {"//server/folder", R"(\\server\folder)"},
    {R"(\\server\folder)", R"(\\server\folder)"},
#endif
};

INSTANTIATE_TEST_SUITE_P(Utils, NormalizePathTest, ValuesIn(normalize_path_values));

using StringPairParam = std::tuple<std::string, std::string>;

class DefaultMountTargetTest : public TestWithParam<StringPairParam>
{
};

TEST_P(DefaultMountTargetTest, mountTargetsDefaultCorrectly)
{
    const auto& [input, expected_output] = GetParam();

    auto result = MP_UTILS.default_mount_target(QString::fromStdString(input));
    EXPECT_EQ(result.toStdString(), expected_output);
}

std::vector<StringPairParam> default_mount_target_values = {
    {"", ""},
    {"/", ""},
    {"/.", ""},
    {"Documents", "/home/ubuntu/Documents"},
    {"Documents/", "/home/ubuntu/Documents"},
    {"Documents/.", "/home/ubuntu/Documents"},
    {"/home/user/Desktop", "/home/ubuntu/Desktop"},
    {"/home/user/Desktop/", "/home/ubuntu/Desktop"},
    {"/folder/subfolder/..", "/home/ubuntu/folder"},
#ifdef MULTIPASS_PLATFORM_WINDOWS
    {R"(Documents\)", "/home/ubuntu/Documents"},
    {R"(C:\Users\user\Documents)", "/home/ubuntu/Documents"},
    {R"(C:\Users\user\Documents\)", "/home/ubuntu/Documents"},
#endif
};

INSTANTIATE_TEST_SUITE_P(Utils, DefaultMountTargetTest, ValuesIn(default_mount_target_values));

class NormalizeMountTargetTest : public TestWithParam<StringPairParam>
{
};

TEST_P(NormalizeMountTargetTest, mountTargetsNormalizeCorrectly)
{
    const auto& [input, expected_output] = GetParam();

    auto result = MP_UTILS.normalize_mount_target(QString::fromStdString(input));
    EXPECT_EQ(result.toStdString(), expected_output);
}

std::vector<StringPairParam> normalize_mount_target_values = {
    {"Documents", "/home/ubuntu/Documents"},
    {"~/Documents", "/home/ubuntu/Documents"},
    {"", "/home/ubuntu"},
    {".", "/home/ubuntu"},
    {"~", "/home/ubuntu"},
    {"..", "/home"},
    {"./", "/home/ubuntu"},
    {"folder/", "/home/ubuntu/folder"},
#ifdef MULTIPASS_PLATFORM_WINDOWS
    {R"(.\)", "/home/ubuntu"},
    {R"(folder\)", "/home/ubuntu/folder"},
    {R"(folder\subfolder)", "/home/ubuntu/folder/subfolder"},
#endif
    {"./folder", "/home/ubuntu/folder"},
    {"../folder", "/home/folder"},
    {"../..//folder", "/folder"},
    {"/usr/local/bin//.././/.//bin/././", "/usr/local/bin"},
    {"folder//subfolder", "/home/ubuntu/folder/subfolder"},
    {"./Documents/../Downloads", "/home/ubuntu/Downloads"},
    {"folder/./subfolder", "/home/ubuntu/folder/subfolder"},
    {"folder/../other-folder", "/home/ubuntu/other-folder"},
    {"//", "/"},
    {"~//Documents", "/home/ubuntu/Documents"},
    {"~/../Documents", "/home/Documents"},
};

INSTANTIATE_TEST_SUITE_P(Utils, NormalizeMountTargetTest, ValuesIn(normalize_mount_target_values));

struct LooksLikePathTest : public TestWithParam<std::pair<std::string, bool>>
{
};

TEST_P(LooksLikePathTest, detectsPaths)
{
    const auto& [input, expected] = GetParam();
    EXPECT_EQ(mp::utils::looks_like_path(input), expected);
}

INSTANTIATE_TEST_SUITE_P(Utils,
                         LooksLikePathTest,
                         Values(std::pair{"./a.img", true},
                                std::pair{"../a.img", true},
                                std::pair{".hidden", true},
                                std::pair{"/abs/a.img", true},
                                std::pair{"dir/a.img", true},
                                std::pair{R"(dir\a.img)", true},
                                std::pair{R"(C:\a\b.img)", true},
                                std::pair{"C:/a.img", true},
                                std::pair{"noble", false},
                                std::pair{"22.04", false},
                                std::pair{"release:noble", false},
                                std::pair{"daily:jammy", false},
                                std::pair{"abcdef12", false},
                                std::pair{"", false}));

struct TestReapSSHProcess : public Test
{
    NiceMock<mpt::MockSSHProcess> proc;
};

TEST_F(TestReapSSHProcess, reapReturnsTrimmedStdoutOnSuccess)
{
    EXPECT_CALL(proc, exit_code(_)).WillOnce(Return(0));
    EXPECT_CALL(proc, read_std_output()).WillOnce(Return("hello\n\n"));

    EXPECT_EQ(MP_UTILS.reap_ssh_process(proc), "hello");
}

TEST_F(TestReapSSHProcess, reapThrowsSSHExecFailureOnNonZeroExitCode)
{
    EXPECT_CALL(proc, exit_code(_)).WillOnce(Return(42));
    EXPECT_CALL(proc, read_std_error()).WillOnce(Return("boom\n"));
    EXPECT_CALL(proc, get_cmd()).WillOnce(ReturnRefOfCopy(std::string{"false"}));

    try
    {
        MP_UTILS.reap_ssh_process(proc);
        FAIL() << "expected SSHExecFailure";
    }
    catch (const mp::SSHExecFailure& e)
    {
        EXPECT_EQ(e.exit_code(), 42);
        EXPECT_THAT(e.what(), HasSubstr("boom"));
    }
}

struct TestExpectsShutdownFromCloudInit : public TestWithParam<std::tuple<std::string, bool>>
{
};

TEST_P(TestExpectsShutdownFromCloudInit, returnsExpectedResultForMode)
{
    const auto& [mode, expected_result] = GetParam();

    YAML::Node user_data_config;
    user_data_config["power_state"]["mode"] = mode;

    EXPECT_EQ(mpu::expects_shutdown_from_cloud_init(user_data_config), expected_result);
}

INSTANTIATE_TEST_SUITE_P(Utils,
                         TestExpectsShutdownFromCloudInit,
                         Values(std::make_tuple("poweroff", true),
                                std::make_tuple("halt", true),
                                std::make_tuple("reboot", false),
                                std::make_tuple("some_other_mode", false)));

TEST(ExpectsShutdownFromCloudInit, returnsFalseWhenPowerStateMissing)
{
    YAML::Node user_data_config;
    user_data_config["some_other_key"] = "some_value";

    EXPECT_FALSE(mpu::expects_shutdown_from_cloud_init(user_data_config));
}

TEST(ExpectsShutdownFromCloudInit, returnsFalseWhenModeMissing)
{
    YAML::Node user_data_config;
    user_data_config["power_state"]["message"] = "Bye Bye";

    EXPECT_FALSE(mpu::expects_shutdown_from_cloud_init(user_data_config));
}

TEST(ExpectsShutdownFromCloudInit, returnsFalseWhenConfigEmpty)
{
    YAML::Node user_data_config;

    EXPECT_FALSE(mpu::expects_shutdown_from_cloud_init(user_data_config));
}

TEST(ExpectsShutdownFromCloudInit, returnsTrueWhenConditionAbsent)
{
    YAML::Node user_data_config;
    user_data_config["power_state"]["mode"] = "poweroff";

    EXPECT_TRUE(mpu::expects_shutdown_from_cloud_init(user_data_config));
}

TEST(ExpectsShutdownFromCloudInit, returnsFalseWhenConditionIsCommandString)
{
    YAML::Node user_data_config;
    user_data_config["power_state"]["mode"] = "poweroff";
    user_data_config["power_state"]["condition"] = "test -f /some/file";

    EXPECT_FALSE(mpu::expects_shutdown_from_cloud_init(user_data_config));
}

TEST(ExpectsShutdownFromCloudInit, returnsFalseWhenConditionIsCommandList)
{
    YAML::Node user_data_config;
    user_data_config["power_state"]["mode"] = "poweroff";
    user_data_config["power_state"]["condition"].push_back("test");
    user_data_config["power_state"]["condition"].push_back("-f");
    user_data_config["power_state"]["condition"].push_back("/some/file");

    EXPECT_FALSE(mpu::expects_shutdown_from_cloud_init(user_data_config));
}
