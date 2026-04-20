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

    setUp(() {
      container = ProviderContainer();
      // Keeps the autoDispose state alive. Without a listener, it is discarded
      // once the event loop turns, and the next read starts from an empty list.
      container.listen(notificationsProvider, (_, __) {});
    });

    tearDown(() {
      container.dispose();
    });

    UpdateInfo state() => container.read(updateProvider);
    UpdateNotifier notifier() => container.read(updateProvider.notifier);
    BuiltList<Widget> notifications() => container.read(notificationsProvider);
    void dismiss(Widget notification) =>
        container.read(notificationsProvider.notifier).remove(notification);

    test('initial state is an empty UpdateInfo', () {
      expect(state(), equals(UpdateInfo()));
    });

    test('set() ignores an update with a blank version', () {
      notifier().set(UpdateInfo(version: ''));
      expect(state(), equals(UpdateInfo()));
      expect(notifications(), isEmpty);
    });

    test('set() stores the update and adds an UpdateAvailableNotification', () {
      notifier().set(UpdateInfo(version: '1.15.0'));
      expect(state(), equals(UpdateInfo(version: '1.15.0')));
      expect(
        notifications().single,
        isA<UpdateAvailableNotification>().having(
          (n) => n.updateInfo,
          'updateInfo',
          UpdateInfo(version: '1.15.0'),
        ),
      );
    });

    test('set() does not add a second notification for an equal update', () {
      notifier().set(UpdateInfo(version: '1.15.0'));
      notifier().set(UpdateInfo(version: '1.15.0'));
      expect(notifications(), hasLength(1));
    });

    test('set() adds a notification for each new version', () {
      notifier().set(UpdateInfo(version: '1.15.0'));
      notifier().set(UpdateInfo(version: '1.16.0'));
      expect(notifications(), hasLength(2));
      expect(state(), equals(UpdateInfo(version: '1.16.0')));
    });

    test('set() shows the notification again after it is dismissed', () {
      notifier().set(UpdateInfo(version: '1.15.0'));
      dismiss(notifications().single);
      notifier().set(UpdateInfo(version: '1.15.0'));
      expect(notifications(), hasLength(1));
    });

    test('listeners are notified of each new version', () {
      final updates = <UpdateInfo>[];
      container.listen(updateProvider, (_, next) => updates.add(next));
      notifier().set(UpdateInfo(version: '1.15.0'));
      notifier().set(UpdateInfo(version: '1.16.0'));
      expect(
        updates,
        equals([UpdateInfo(version: '1.15.0'), UpdateInfo(version: '1.16.0')]),
      );
    });

    test('listeners are not notified again when a dismissed update returns',
        () {
      final updates = <UpdateInfo>[];
      container.listen(updateProvider, (_, next) => updates.add(next));
      notifier().set(UpdateInfo(version: '1.15.0'));
      dismiss(notifications().single);
      notifier().set(UpdateInfo(version: '1.15.0'));
      expect(updates, equals([UpdateInfo(version: '1.15.0')]));
    });
  });
}
