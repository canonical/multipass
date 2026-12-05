import 'package:flutter/material.dart';

import 'settings/setting_widgets.dart';

class Dropdown<T> extends StatelessWidget {
  final String? label;
  final String? hint;
  final T? value;
  final ValueChanged<T?>? onChanged;
  final Map<T, String> items;
  final double width;
  final String? errorText;
  final bool enabled;

  const Dropdown({
    super.key,
    this.label,
    this.hint,
    this.value,
    required this.onChanged,
    required this.items,
    this.width = 360,
    this.errorText,
    this.enabled = true,
  });

  @override
  Widget build(BuildContext context) {
    final dropdown = DropdownButton<T>(
      icon: const Icon(Icons.keyboard_arrow_down),
      isDense: true,
      isExpanded: true,
      focusColor: Colors.white,
      underline: const SizedBox.shrink(),
      hint: hint == null
          ? null
          : Text(hint!, style: const TextStyle(fontStyle: FontStyle.italic)),
      value: items.containsKey(value) ? value : null,
      onChanged: enabled ? onChanged : null,
      items: items.entries
          .map((e) => DropdownMenuItem(value: e.key, child: Text(e.value)))
          .toList(),
    );

    final styledDropdown = SizedBox(
      width: width,
      child: InputDecorator(
        decoration: InputDecoration(
          contentPadding: const EdgeInsets.symmetric(
            horizontal: 8,
            vertical: 13,
          ),
          errorText: errorText,
        ),
        child: Theme(
          data: Theme.of(context).copyWith(
            splashColor: Colors.transparent,
            highlightColor: Colors.transparent,
            hoverColor: Colors.transparent,
          ),
          child: dropdown,
        ),
      ),
    );

    return Row(
      children: [
        if (label != null) ...[
          Expanded(child: Text(label!, style: settingLabelStyle)),
        ],
        styledDropdown,
      ],
    );
  }
}
