import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:multipass_gui/settings/setting_widgets.dart';

Widget _wrap(Widget child) => MaterialApp(
      home: Scaffold(body: SizedBox(width: 900, child: child)),
    );

void main() {
  testWidgets('SettingsSectionTitle renders its text in bold', (tester) async {
    await tester.pumpWidget(_wrap(const SettingsSectionTitle('Title')));

    final text = tester.widget<Text>(find.text('Title'));
    expect(text.style?.fontWeight, FontWeight.bold);
  });
}
