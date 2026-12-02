import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:multipass_gui/notifications/notifications_provider.dart';
import 'package:multipass_gui/providers.dart';
import 'package:multipass_gui/update_available.dart';

void main() {
  group('checkForUpdate', () {
    // checkForUpdate() writes to the global providerContainer, which is a
    // `late final`, so it can only be assigned once per test file. Created in
    // setUpAll, the container is disposed after all tests in the file.
    setUpAll(() {
      providerContainer = ProviderContainer.test();
    });

    tearDown(() {
      providerContainer.invalidate(updateProvider);
      providerContainer.invalidate(notificationsProvider);
    });

    final updateInfo = UpdateInfo(version: '1.15.0');

    for (final reply in <RpcMessage>[
      LaunchReply(updateInfo: updateInfo),
      InfoReply(updateInfo: updateInfo),
      ListReply(updateInfo: updateInfo),
      NetworksReply(updateInfo: updateInfo),
      StartReply(updateInfo: updateInfo),
      RestartReply(updateInfo: updateInfo),
      VersionReply(updateInfo: updateInfo),
    ]) {
      test('forwards update info from ${reply.runtimeType}', () {
        checkForUpdate(reply);
        expect(providerContainer.read(updateProvider), equals(updateInfo));
      });
    }

    test('ignores a reply that carries no update info', () {
      checkForUpdate(ImagesReply());
      expect(providerContainer.read(updateProvider), equals(UpdateInfo()));
    });
  });
}
