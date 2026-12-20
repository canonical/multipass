import 'package:built_collection/built_collection.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:multipass_gui/l10n/app_localizations.dart';
import 'package:multipass_gui/providers.dart';
import 'package:multipass_gui/sidebar.dart';
import 'package:multipass_gui/vm_table/search_box.dart';
import 'package:multipass_gui/vm_table/vm_table_headers.dart';
import 'package:multipass_gui/vm_table/vms.dart';

DetailedInfoItem _vm(String name, {Status status = Status.RUNNING}) =>
    DetailedInfoItem(
      name: name,
      instanceStatus: InstanceStatus(status: status),
    );

final _vms = [_vm('vm1'), _vm('vm2')];

Future<ProviderContainer> _pumpWidget(
  WidgetTester tester,
  Widget child, {
  List<DetailedInfoItem>? vms,
  Set<String> selected = const {},
}) async {
  final container = ProviderContainer(
    overrides: [vmInfosProvider.overrideWithValue(vms ?? _vms)],
  );
  addTearDown(container.dispose);
  container.read(selectedVmsProvider.notifier).set(BuiltSet(selected));

  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(body: child),
      ),
    ),
  );
  return container;
}

Checkbox _checkbox(WidgetTester tester) => tester.widget(find.byType(Checkbox));

Future<void> _tapCheckbox(WidgetTester tester) async {
  await tester.tap(find.byType(Checkbox));
  await tester.pump();
}

void main() {
  group('SelectVmCheckbox', () {
    testWidgets('is unchecked when the vm is not selected', (tester) async {
      await _pumpWidget(tester, const SelectVmCheckbox('vm1'));

      expect(_checkbox(tester).value, isFalse);
    });

    testWidgets('is checked when the vm is selected', (tester) async {
      await _pumpWidget(
        tester,
        const SelectVmCheckbox('vm1'),
        selected: {'vm1'},
      );

      expect(_checkbox(tester).value, isTrue);
    });

    testWidgets('tapping selects the vm', (tester) async {
      final container = await _pumpWidget(
        tester,
        const SelectVmCheckbox('vm1'),
        selected: {'vm2'},
      );

      await _tapCheckbox(tester);

      expect(container.read(selectedVmsProvider), {'vm1', 'vm2'});
      expect(_checkbox(tester).value, isTrue);
    });

    testWidgets('tapping deselects a selected vm', (tester) async {
      final container = await _pumpWidget(
        tester,
        const SelectVmCheckbox('vm1'),
        selected: {'vm1', 'vm2'},
      );

      await _tapCheckbox(tester);

      expect(container.read(selectedVmsProvider), {'vm2'});
      expect(_checkbox(tester).value, isFalse);
    });
  });

  group('SelectAllCheckbox', () {
    testWidgets('is unchecked when no vms are selected', (tester) async {
      await _pumpWidget(tester, const SelectAllCheckbox());

      expect(_checkbox(tester).value, isFalse);
    });

    testWidgets('is checked when all vms are selected', (tester) async {
      await _pumpWidget(
        tester,
        const SelectAllCheckbox(),
        selected: {'vm1', 'vm2'},
      );

      expect(_checkbox(tester).value, isTrue);
    });

    testWidgets('is indeterminate when some vms are selected', (tester) async {
      await _pumpWidget(tester, const SelectAllCheckbox(), selected: {'vm1'});

      expect(_checkbox(tester).value, isNull);
    });

    testWidgets('tapping selects all vms when none are selected',
        (tester) async {
      final container = await _pumpWidget(tester, const SelectAllCheckbox());

      await _tapCheckbox(tester);

      expect(container.read(selectedVmsProvider), {'vm1', 'vm2'});
    });

    for (final selected in [
      {'vm1'},
      {'vm1', 'vm2'},
    ]) {
      testWidgets('tapping deselects all vms when $selected are selected',
          (tester) async {
        final container = await _pumpWidget(
          tester,
          const SelectAllCheckbox(),
          selected: selected,
        );

        await _tapCheckbox(tester);

        expect(container.read(selectedVmsProvider), isEmpty);
      });
    }

    testWidgets('tapping selects only the vms matching the search',
        (tester) async {
      final container = await _pumpWidget(
        tester,
        const SelectAllCheckbox(),
        vms: [_vm('web-1'), _vm('web-2'), _vm('db')],
      );
      container.read(searchNameProvider.notifier).set('web');
      await tester.pump();

      await _tapCheckbox(tester);

      expect(container.read(selectedVmsProvider), {'web-1', 'web-2'});
    });

    testWidgets('tapping selects only running vms when showing running only',
        (tester) async {
      final container = await _pumpWidget(
        tester,
        const SelectAllCheckbox(),
        vms: [_vm('vm1'), _vm('vm2', status: Status.STOPPED)],
      );
      container.read(runningOnlyProvider.notifier).set(true);
      await tester.pump();

      await _tapCheckbox(tester);

      expect(container.read(selectedVmsProvider), {'vm1'});
    });
  });

  group('VmNameLink', () {
    testWidgets('tapping navigates to the vm details page', (tester) async {
      final container = await _pumpWidget(
        tester,
        const VmNameLink('vm1'),
      );

      await tester.tap(find.byType(VmNameLink));
      await tester.pump();

      expect(container.read(sidebarKeyProvider), 'vm-vm1');
    });
  });
}
