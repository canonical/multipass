import 'package:flutter/widgets.dart';

import '../display_field.dart';
import 'constants.dart';

class SettingsSectionTitle extends StatelessWidget {
  const SettingsSectionTitle(this.text, {super.key});

  final String text;

  @override
  Widget build(BuildContext context) => Text(
        text,
        style: const TextStyle(fontSize: 16, fontWeight: FontWeight.bold),
      );
}

class SettingsDisplayField extends DisplayField {
  const SettingsDisplayField({
    super.key,
    super.label,
    super.text,
    super.copyable = true,
  }) : super(
          labelStyle: settingLabelStyle,
          width: settingFieldWidth,
        );
}
