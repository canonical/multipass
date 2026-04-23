import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:multipass_gui/notifications/notifications_provider.dart';
import 'package:multipass_gui/providers.dart';
import 'package:multipass_gui/update_available.dart';

void main() {
  group('checkForUpdate', () {
    // checkForUpdate() writes to the global providerContainer, which is a
    // `late final`, so it can only be assigned once per test file.
    setUpAll(() {
      providerContainer = ProviderContainer();
    });

    tearDownAll(() {
      providerContainer.dispose();
    });

    tearDown(() {
      providerContainer.invalidate(updateProvider);
      providerContainer.invalidate(notificationsProvider);
    });

    for (final (name, reply) in <(String, RpcMessage)>[
      ('LaunchReply', LaunchReply(updateInfo: UpdateInfo(version: '1.15.0'))),
      ('InfoReply', InfoReply(updateInfo: UpdateInfo(version: '1.15.0'))),
      ('ListReply', ListReply(updateInfo: UpdateInfo(version: '1.15.0'))),
      (
        'NetworksReply',
        NetworksReply(updateInfo: UpdateInfo(version: '1.15.0')),
      ),
      ('StartReply', StartReply(updateInfo: UpdateInfo(version: '1.15.0'))),
      ('RestartReply', RestartReply(updateInfo: UpdateInfo(version: '1.15.0'))),
      ('VersionReply', VersionReply(updateInfo: UpdateInfo(version: '1.15.0'))),
    ]) {
      test('forwards the update info of a $name', () {
        checkForUpdate(reply);
        expect(
          providerContainer.read(updateProvider),
          equals(UpdateInfo(version: '1.15.0')),
        );
      });
    }

    test('ignores a reply that carries no update info', () {
      checkForUpdate(ImagesReply());
      expect(providerContainer.read(updateProvider), equals(UpdateInfo()));
    });
  });
}
