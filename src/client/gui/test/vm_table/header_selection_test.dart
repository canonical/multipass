import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:multipass_gui/l10n/app_localizations.dart';
import 'package:multipass_gui/vm_table/header_selection.dart';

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

void main() {
  group('HeaderSelection', () {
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
  });
}
