import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:multipass_gui/l10n/app_localizations.dart';
import 'package:multipass_gui/l10n/app_localizations_en.dart';
import 'package:multipass_gui/vm_table/header_selection.dart';
import 'package:multipass_gui/vm_table/vm_table_headers.dart';

final _l10n = AppLocalizationsEn();

Future<ProviderContainer> _pump(WidgetTester tester, Widget widget) async {
  final container = ProviderContainer();
  addTearDown(container.dispose);
  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(body: widget),
      ),
    ),
  );
  return container;
}

bool? _checkboxValue(WidgetTester tester, String label) {
  return tester
      .widget<CheckboxListTile>(
        find.widgetWithText(CheckboxListTile, label),
      )
      .value;
}

void main() {
  group('HeaderSelectionTile', () {
    testWidgets('shows the provided label', (tester) async {
      await _pump(tester, const HeaderSelectionTile('CPU USAGE', 'CPU Usage'));

      expect(find.text('CPU Usage'), findsOneWidget);
    });

    testWidgets('checkbox reflects the enabled state of its header',
        (tester) async {
      final container =
          await _pump(tester, const HeaderSelectionTile('STATE', 'State'));
      expect(_checkboxValue(tester, 'State'), isTrue);

      container
          .read(enabledHeadersProvider.notifier)
          .toggleHeader('STATE', false);
      await tester.pump();

      expect(_checkboxValue(tester, 'State'), isFalse);
    });

    testWidgets('tapping toggles only its own header', (tester) async {
      final container =
          await _pump(tester, const HeaderSelectionTile('STATE', 'State'));

      await tester.tap(find.byType(CheckboxListTile));
      await tester.pump();

      final enabledHeaders = container.read(enabledHeadersProvider);
      expect(enabledHeaders['STATE'], isFalse);
      expect(
        enabledHeaders.entries
            .where((e) => e.key != 'STATE')
            .map((e) => e.value),
        everyElement(isTrue),
      );

      await tester.tap(find.byType(CheckboxListTile));
      await tester.pump();

      expect(container.read(enabledHeadersProvider)['STATE'], isTrue);
    });
  });

  group('HeaderSelection', () {
    Future<ProviderContainer> pumpAndOpen(WidgetTester tester) async {
      final container = await _pump(tester, const HeaderSelection());
      await tester.tap(find.text(_l10n.vmTableColumnsButton));
      await tester.pumpAndSettle();
      return container;
    }

    testWidgets('shows the Columns button', (tester) async {
      await _pump(tester, const HeaderSelection());

      expect(find.text(_l10n.vmTableColumnsButton), findsOneWidget);
      expect(find.byType(CheckboxListTile), findsNothing);
    });

    testWidgets(
        'Columns button grows with the text scale instead of overflowing',
        (tester) async {
      await _pump(
        tester,
        const MediaQuery(
          data: MediaQueryData(textScaler: TextScaler.linear(2)),
          child: HeaderSelection(),
        ),
      );

      expect(tester.takeException(), isNull);
      expect(
        tester.getSize(find.byType(HeaderSelection)).width,
        greaterThan(120),
      );
    });

    testWidgets('offers a checkbox for every column except NAME',
        (tester) async {
      await pumpAndOpen(tester);

      final hideable =
          headers.where((h) => h.name != 'checkbox' && h.name != 'NAME');
      expect(find.byType(CheckboxListTile), findsNWidgets(hideable.length));
      expect(
        find.widgetWithText(CheckboxListTile, _l10n.vmTableColumnName),
        findsNothing,
      );
      expect(
        find.widgetWithText(CheckboxListTile, _l10n.vmStatImage),
        findsOneWidget,
      );
    });

    testWidgets('toggling a column keeps the menu open and updates its state',
        (tester) async {
      final container = await pumpAndOpen(tester);
      final tileCount = tester.widgetList(find.byType(CheckboxListTile)).length;

      await tester.tap(find.text(_l10n.vmStatImage));
      await tester.pumpAndSettle();

      expect(container.read(enabledHeadersProvider)['IMAGE'], isFalse);
      expect(_checkboxValue(tester, _l10n.vmStatImage), isFalse);
      expect(find.byType(CheckboxListTile), findsNWidgets(tileCount));
    });
  });
}
