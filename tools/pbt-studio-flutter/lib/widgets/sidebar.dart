// Collapsible dark sidebar inspired by src/client/gui/lib/sidebar.dart
// (copy-pasted color/width tokens so production multipass.gui stays untouched).
import 'package:flutter/material.dart';

import '../theme.dart';

enum StudioNavTab { plan, execute, results, options }

class StudioSideBar extends StatelessWidget {
  const StudioSideBar({
    super.key,
    required this.selected,
    required this.onSelect,
    required this.jobRunning,
  });

  static const double width = 188;

  final StudioNavTab selected;
  final ValueChanged<StudioNavTab> onSelect;
  final bool jobRunning;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: width,
      color: MultipassColors.sidebarBg,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Padding(
            padding: EdgeInsets.fromLTRB(16, 18, 16, 14),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  'Multipass',
                  style: TextStyle(
                    color: Colors.white,
                    fontSize: 18,
                    fontWeight: FontWeight.bold,
                  ),
                ),
                SizedBox(height: 2),
                Text(
                  'PBT Studio',
                  style: TextStyle(color: Color(0xffCCCCCC), fontSize: 12.5),
                ),
              ],
            ),
          ),
          const Divider(color: Color(0xff444444), height: 1),
          const SizedBox(height: 8),
          _NavItem(
            icon: Icons.playlist_add_check_outlined,
            label: 'Plan',
            selected: selected == StudioNavTab.plan,
            enabled: true,
            onTap: () => onSelect(StudioNavTab.plan),
          ),
          _NavItem(
            icon: Icons.play_circle_outline,
            label: 'Execute',
            selected: selected == StudioNavTab.execute,
            enabled: true,
            badge: jobRunning ? 'BUSY' : null,
            onTap: () => onSelect(StudioNavTab.execute),
          ),
          _NavItem(
            icon: Icons.assessment_outlined,
            label: 'Results',
            selected: selected == StudioNavTab.results,
            enabled: true,
            badge: jobRunning ? 'BUSY' : null,
            onTap: () => onSelect(StudioNavTab.results),
          ),
          const Spacer(),
          const Divider(color: Color(0xff444444), height: 1),
          _NavItem(
            icon: Icons.tune_outlined,
            label: 'Options',
            selected: selected == StudioNavTab.options,
            enabled: true,
            onTap: () => onSelect(StudioNavTab.options),
          ),
          const SizedBox(height: 8),
        ],
      ),
    );
  }
}

class _NavItem extends StatelessWidget {
  const _NavItem({
    required this.icon,
    required this.label,
    required this.selected,
    required this.enabled,
    required this.onTap,
    this.badge,
  });

  final IconData icon;
  final String label;
  final bool selected;
  final bool enabled;
  final VoidCallback onTap;
  final String? badge;

  @override
  Widget build(BuildContext context) {
    final fg = !enabled
        ? const Color(0xff777777)
        : selected
        ? Colors.white
        : const Color(0xffDDDDDD);

    return Material(
      color: selected ? MultipassColors.sidebarSelectedBg : Colors.transparent,
      child: InkWell(
        onTap: enabled ? onTap : null,
        child: Container(
          decoration: BoxDecoration(
            border: Border(
              left: BorderSide(
                color: selected ? Colors.white : Colors.transparent,
                width: 3,
              ),
            ),
          ),
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
          child: Row(
            children: [
              Icon(icon, color: fg, size: 18),
              const SizedBox(width: 10),
              Expanded(
                child: Text(
                  label,
                  style: TextStyle(
                    color: fg,
                    fontSize: 13.5,
                    fontWeight: selected ? FontWeight.bold : FontWeight.normal,
                  ),
                ),
              ),
              if (badge != null)
                Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 5,
                    vertical: 1,
                  ),
                  decoration: BoxDecoration(
                    color: MultipassColors.infoBlue,
                    borderRadius: BorderRadius.circular(2),
                  ),
                  child: Text(
                    badge!,
                    style: const TextStyle(
                      color: Colors.white,
                      fontSize: 10,
                      fontWeight: FontWeight.bold,
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
