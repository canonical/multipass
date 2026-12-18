import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../ffi.dart';
import '../l10n/app_localizations.dart';
import '../providers.dart';
import 'setting_widgets.dart';

class AboutSection extends ConsumerWidget {
  const AboutSection({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l10n = AppLocalizations.of(context)!;
    final daemonVersion = ref.watch(daemonVersionProvider);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SettingsSectionTitle(l10n.aboutTitle),
        const SizedBox(height: 20),
        SettingsDisplayField(
          label: l10n.aboutVersionLabel,
          text: multipassVersion,
        ),
        if (multipassVersion != daemonVersion) const SizedBox(height: 20),
        if (multipassVersion != daemonVersion)
          SettingsDisplayField(
            label: l10n.aboutDaemonVersionLabel,
            text: daemonVersion,
          ),
        const SizedBox(height: 20),
        const SettingsDisplayField(
          label: 'Copyright © Canonical, Ltd.',
          copyable: false,
        ),
      ],
    );
  }
}
