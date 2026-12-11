import 'package:basics/basics.dart';
import 'package:built_collection/built_collection.dart';
import 'package:material_ui/material_ui.dart' hide Tooltip;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../colors.dart';
import '../copyable_text.dart';
import '../extensions.dart';
import '../l10n/app_localizations.dart';
import '../providers.dart';
import '../sidebar.dart';
import '../tooltip.dart';
import '../vm_details/cpu_sparkline.dart';
import '../vm_details/ip_addresses.dart';
import '../vm_details/memory_usage.dart';
import '../vm_details/vm_status_icon.dart';
import 'search_box.dart';
import 'table.dart';
import 'vms.dart';

/// Returns a [childBuilder] for [TableHeader] that renders a localized column label.
Widget Function(String) _l10nHeader(String Function(AppLocalizations) label) {
  return (_) => Builder(
    builder: (context) =>
        TableHeader.defaultHeaderBuilder(label(AppLocalizations.of(context)!)),
  );
}

final headers = <TableHeader<VmInfo>>[
  TableHeader(
    name: 'checkbox',
    childBuilder: (_) => const SelectAllCheckbox(),
    width: 50,
    minWidth: 50,
    cellBuilder: (info) => SelectVmCheckbox(info.name),
  ),
  TableHeader(
    name: 'NAME',
    childBuilder: _l10nHeader((l10n) => l10n.vmTableColumnName),
    width: 115,
    minWidth: 70,
    sortKey: (info) => info.name,
    cellBuilder: (info) => VmNameLink(info.name),
  ),
  TableHeader(
    name: 'STATE',
    childBuilder: _l10nHeader((l10n) => l10n.vmStatState),
    width: 110,
    minWidth: 70,
    sortKey: (info) => info.instanceStatus.status.name,
    cellBuilder: (info) => Consumer(
      builder: (_, ref, __) => VmStatusIcon(
        info.instanceStatus.status,
        isLaunching: ref.watch(isLaunchingProvider(info.name)),
      ),
    ),
  ),
  TableHeader(
    name: 'ZONE',
    childBuilder: _l10nHeader((l10n) => l10n.vmTableColumnZone),
    width: 100,
    minWidth: 70,
    // Sorting is data-only and has no BuildContext, so this fallback is not user-visible.
    sortKey: (info) => info.zone.name.isEmpty ? 'n/a' : info.zone.name,
    cellBuilder: (info) => Builder(
      builder: (context) => Text(
        (info.zone.name.isEmpty
                ? AppLocalizations.of(context)!.vmTableZoneUnsupported
                : info.zone.name)
            .nonBreaking,
        overflow: TextOverflow.ellipsis,
      ),
    ),
  ),
  TableHeader(
    name: 'CPU USAGE',
    childBuilder: _l10nHeader((l10n) => l10n.vmStatCpuUsage),
    width: 130,
    minWidth: 100,
    cellBuilder: (info) => CpuSparkline(info.name),
  ),
  TableHeader(
    name: 'MEMORY USAGE',
    childBuilder: _l10nHeader((l10n) => l10n.vmStatMemoryUsage),
    width: 140,
    minWidth: 130,
    cellBuilder: (info) => MemoryUsage(
      used: info.instanceInfo.memoryUsage,
      total: info.memoryTotal,
    ),
  ),
  TableHeader(
    name: 'DISK USAGE',
    childBuilder: _l10nHeader((l10n) => l10n.vmStatDiskUsage),
    width: 130,
    minWidth: 100,
    cellBuilder: (info) =>
        MemoryUsage(used: info.instanceInfo.diskUsage, total: info.diskTotal),
  ),
  TableHeader(
    name: 'IMAGE',
    childBuilder: _l10nHeader((l10n) => l10n.vmStatImage),
    width: 140,
    minWidth: 70,
    cellBuilder: (info) {
      final image = info.instanceInfo.currentRelease;
      return CopyableText(image.isNotBlank ? image.nonBreaking : '-');
    },
  ),
  TableHeader(
    name: 'PRIVATE IP',
    childBuilder: _l10nHeader((l10n) => l10n.vmStatPrivateIp),
    width: 140,
    minWidth: 100,
    cellBuilder: (info) => IpAddresses(info.instanceInfo.ipv4.take(1)),
  ),
  TableHeader(
    name: 'PUBLIC IP',
    childBuilder: _l10nHeader((l10n) => l10n.vmStatPublicIp),
    width: 140,
    minWidth: 100,
    cellBuilder: (info) => IpAddresses(info.instanceInfo.ipv4.skip(1)),
  ),
];

class SelectAllCheckbox extends ConsumerWidget {
  const SelectAllCheckbox({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final selectedVms = ref.watch(selectedVmsProvider);
    final searchName = ref.watch(searchNameProvider);
    final runningOnly = ref.watch(runningOnlyProvider);
    final vmNames = ref
        .watch(vmInfosProvider)
        .where((i) => !runningOnly || i.instanceStatus.status == Status.RUNNING)
        .where((i) => i.name.contains(searchName))
        .map((i) => i.name)
        .toList();
    final allSelected = selectedVms.containsAll(vmNames);

    void toggleSelectedAll(bool isSelected) {
      final newState = isSelected ? vmNames.toBuiltSet() : BuiltSet<String>();
      ref.read(selectedVmsProvider.notifier).set(newState);
    }

    return Center(
      child: Checkbox(
        tristate: true,
        value: selectedVms.isEmpty ? false : (allSelected ? true : null),
        onChanged: (checked) => toggleSelectedAll(checked ?? false),
      ),
    );
  }
}

class SelectVmCheckbox extends ConsumerWidget {
  final String name;

  const SelectVmCheckbox(this.name, {super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final selected = ref.watch(
      selectedVmsProvider.select((selectedVms) {
        return selectedVms.contains(name);
      }),
    );

    void toggleSelected(bool isSelected) {
      ref.read(selectedVmsProvider.notifier).toggle(name, isSelected);
    }

    return Center(
      child: Checkbox(
        value: selected,
        onChanged: (checked) => toggleSelected(checked!),
      ),
    );
  }
}

class VmNameLink extends ConsumerWidget {
  final String name;

  const VmNameLink(this.name, {super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    goToVm() => ref.read(sidebarKeyProvider.notifier).set('vm-$name');

    return Tooltip(
      message: name,
      child: Text.rich(
        name.nonBreaking.span.link(ref, goToVm),
        style: TextStyle(color: context.colors.textPrimary),
        overflow: TextOverflow.ellipsis,
      ),
    );
  }
}
