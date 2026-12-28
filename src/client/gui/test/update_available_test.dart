import 'package:built_collection/built_collection.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:multipass_gui/grpc_client.dart';
import 'package:multipass_gui/notifications/notifications_provider.dart';
import 'package:multipass_gui/update_available.dart';

void main() {
  group('UpdateNotifier', () {
    late ProviderContainer container;
    late UpdateNotifier notifier;

    setUp(() {
      container = ProviderContainer.test();
      // Keeps the autoDispose state alive. Without a listener, it is discarded
      // once the event loop turns, and the next read starts from an empty list.
      container.listen(notificationsProvider, (_, __) {});
      notifier = container.read(updateProvider.notifier);
    });

    UpdateInfo state() => container.read(updateProvider);
    BuiltList<Widget> notifications() => container.read(notificationsProvider);
    void dismiss(Widget notification) =>
        container.read(notificationsProvider.notifier).remove(notification);

    final updateInfo = UpdateInfo(version: '1.15.0');
    final newerUpdateInfo = UpdateInfo(version: '1.16.0');

    test('initial state is an empty UpdateInfo', () {
      expect(state(), equals(UpdateInfo()));
    });

    test('set() ignores an update with a blank version', () {
      notifier.set(UpdateInfo(version: ''));
      expect(state(), equals(UpdateInfo()));
      expect(notifications(), isEmpty);
    });

    test('set() stores the update and adds an UpdateAvailableNotification', () {
      notifier.set(updateInfo);
      expect(state(), equals(updateInfo));
      expect(
        notifications().single,
        isA<UpdateAvailableNotification>().having(
          (n) => n.updateInfo,
          'updateInfo',
          updateInfo,
        ),
      );
    });

    test('set() does not add a second notification for an equal update', () {
      notifier.set(updateInfo);
      // A new reply carries an equal but distinct UpdateInfo.
      notifier.set(updateInfo.deepCopy());
      expect(notifications(), hasLength(1));
    });

    test('set() adds a notification for each new version', () {
      notifier.set(updateInfo);
      notifier.set(newerUpdateInfo);
      expect(notifications(), hasLength(2));
      expect(state(), equals(newerUpdateInfo));
    });

    test('set() shows the notification again after it is dismissed', () {
      notifier.set(updateInfo);
      dismiss(notifications().single);
      notifier.set(updateInfo.deepCopy());
      expect(notifications(), hasLength(1));
    });

    test('listeners are notified of each new version', () {
      final updates = <UpdateInfo>[];
      container.listen(updateProvider, (_, next) => updates.add(next));
      notifier.set(updateInfo);
      notifier.set(newerUpdateInfo);
      expect(
        updates,
        equals([updateInfo, newerUpdateInfo]),
      );
    });

    test('listeners are not notified again when a dismissed update returns',
        () {
      final updates = <UpdateInfo>[];
      container.listen(updateProvider, (_, next) => updates.add(next));
      notifier.set(updateInfo);
      dismiss(notifications().single);
      notifier.set(updateInfo.deepCopy());
      expect(updates, equals([updateInfo]));
    });
  });
}
