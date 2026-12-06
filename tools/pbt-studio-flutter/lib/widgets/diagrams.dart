import 'package:flutter/material.dart';

import '../theme.dart';

class LifecycleVmItem {
  const LifecycleVmItem({required this.name, required this.state});
  final String name;
  final String state;
}

class SnapshotNodeItem {
  const SnapshotNodeItem({
    required this.vmName,
    required this.name,
    required this.parent,
    required this.isModelHead,
    required this.isMismatched,
  });

  final String vmName;
  final String name;
  final String? parent;
  final bool isModelHead;
  final bool isMismatched;
}

class LifecycleDiagramCard extends StatelessWidget {
  const LifecycleDiagramCard({
    super.key,
    required this.title,
    required this.vms,
  });

  final String title;
  final List<LifecycleVmItem> vms;

  @override
  Widget build(BuildContext context) {
    const states = [
      ('Absent', MultipassColors.textSecondary),
      ('Running', MultipassColors.primaryGreen),
      ('Stopped', MultipassColors.infoBlue),
      ('Suspended', MultipassColors.warningAmber),
    ];

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          title,
          style: const TextStyle(
            fontWeight: FontWeight.bold,
            fontSize: 12.5,
            color: MultipassColors.textSecondary,
          ),
        ),
        const SizedBox(height: 6),
        Container(
          padding: const EdgeInsets.all(8),
          decoration: BoxDecoration(
            color: MultipassColors.surfaceSubtle,
            border: Border.all(color: MultipassColors.borderSubtle),
            borderRadius: BorderRadius.circular(2),
          ),
          child: Row(
            children: [
              for (int i = 0; i < states.length; i++) ...[
                if (i > 0) const SizedBox(width: 8),
                Expanded(
                  child: _StateBox(
                    label: states[i].$1,
                    color: states[i].$2,
                    vmNames: vms
                        .where(
                          (v) =>
                              v.state.toLowerCase() ==
                              states[i].$1.toLowerCase(),
                        )
                        .map((v) => v.name)
                        .toList(),
                  ),
                ),
              ],
            ],
          ),
        ),
      ],
    );
  }
}

class _StateBox extends StatelessWidget {
  const _StateBox({
    required this.label,
    required this.color,
    required this.vmNames,
  });

  final String label;
  final Color color;
  final List<String> vmNames;

  @override
  Widget build(BuildContext context) {
    final active = vmNames.isNotEmpty;
    return Container(
      constraints: const BoxConstraints(minHeight: 74),
      padding: const EdgeInsets.all(6),
      decoration: BoxDecoration(
        color: active ? color.withAlpha(20) : Colors.white,
        border: Border.all(
          color: active ? color : MultipassColors.borderSubtle,
          width: active ? 1.5 : 1.0,
        ),
        borderRadius: BorderRadius.circular(2),
      ),
      child: Column(
        children: [
          Text(
            label,
            style: TextStyle(
              color: color,
              fontWeight: FontWeight.bold,
              fontSize: 11.5,
            ),
          ),
          const SizedBox(height: 6),
          if (vmNames.isEmpty)
            const Text(
              '—',
              style: TextStyle(color: MultipassColors.textSecondary),
            )
          else
            Wrap(
              spacing: 4,
              runSpacing: 4,
              alignment: WrapAlignment.center,
              children: [
                for (final vm in vmNames)
                  Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 5,
                      vertical: 1,
                    ),
                    decoration: BoxDecoration(
                      color: Colors.white,
                      border: Border.all(color: color),
                      borderRadius: BorderRadius.circular(2),
                    ),
                    child: Text(
                      vm,
                      style: const TextStyle(
                        fontFamily: 'UbuntuMono',
                        fontSize: 11,
                      ),
                    ),
                  ),
              ],
            ),
        ],
      ),
    );
  }
}

class SnapshotTreeDiagram extends StatelessWidget {
  const SnapshotTreeDiagram({
    super.key,
    required this.title,
    required this.nodes,
  });

  final String title;
  final List<SnapshotNodeItem> nodes;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          title,
          style: const TextStyle(
            fontWeight: FontWeight.bold,
            fontSize: 12,
            color: MultipassColors.textSecondary,
          ),
        ),
        const SizedBox(height: 4),
        if (nodes.isEmpty)
          const Text(
            '(no snapshots)',
            style: TextStyle(
              fontStyle: FontStyle.italic,
              color: MultipassColors.textSecondary,
              fontSize: 12,
            ),
          )
        else
          Container(
            width: double.infinity,
            height: _computeHeight(nodes),
            decoration: BoxDecoration(
              color: MultipassColors.surfaceSubtle,
              border: Border.all(color: MultipassColors.borderSubtle),
              borderRadius: BorderRadius.circular(2),
            ),
            child: CustomPaint(painter: _SnapshotTreePainter(nodes)),
          ),
      ],
    );
  }

  static double _computeHeight(List<SnapshotNodeItem> nodes) {
    final parentMap = {for (final n in nodes) n.name: n.parent};
    final byDepth = <int, int>{};
    for (final n in nodes) {
      int depth = 0;
      String? cur = n.parent;
      int guard = 0;
      while (cur != null && guard <= nodes.length) {
        depth++;
        cur = parentMap[cur];
        guard++;
      }
      byDepth[depth] = (byDepth[depth] ?? 0) + 1;
    }
    final maxLanes = byDepth.values.fold<int>(1, (a, b) => a > b ? a : b);
    return (maxLanes * 40.0 + 24.0).clamp(68.0, 260.0);
  }
}

class _SnapshotTreePainter extends CustomPainter {
  _SnapshotTreePainter(this.nodes);
  final List<SnapshotNodeItem> nodes;

  @override
  void paint(Canvas canvas, Size size) {
    final byName = {for (final n in nodes) n.name: n};
    final byDepth = <int, List<SnapshotNodeItem>>{};
    int maxDepth = 0;
    for (final n in nodes) {
      int depth = 0;
      String? cur = n.parent;
      int guard = 0;
      while (cur != null && guard <= nodes.length) {
        depth++;
        cur = byName[cur]?.parent;
        guard++;
      }
      if (depth > maxDepth) maxDepth = depth;
      byDepth.putIfAbsent(depth, () => []).add(n);
    }

    const padX = 16.0;
    const padY = 12.0;
    final numLayers = maxDepth + 1;
    final nodeW = (((size.width - padX * 2) / numLayers) - 16.0).clamp(
      54.0,
      92.0,
    );
    const nodeH = 26.0;
    final stepX = numLayers <= 1
        ? 0.0
        : (size.width - padX * 2 - nodeW) / (numLayers - 1);

    final centers = <String, Offset>{};
    for (final entry in byDepth.entries) {
      final layer = entry.key;
      final list = entry.value..sort((a, b) => a.name.compareTo(b.name));
      final x = padX + layer * stepX + nodeW * 0.5;
      final laneH = (size.height - padY * 2) / list.length;
      for (int i = 0; i < list.length; i++) {
        final y = padY + (i + 0.5) * laneH;
        centers[list[i].name] = Offset(x, y);
      }
    }

    // Draw parent -> child edges.
    for (final n in nodes) {
      final parent = n.parent;
      if (parent != null &&
          centers.containsKey(parent) &&
          centers.containsKey(n.name)) {
        final p = centers[parent]!;
        final c = centers[n.name]!;
        final paint = Paint()
          ..color = n.isMismatched
              ? MultipassColors.dangerRed
              : MultipassColors.infoBlue
          ..strokeWidth = n.isMismatched ? 2.2 : 1.5;
        canvas.drawLine(
          Offset(p.dx + nodeW * 0.5, p.dy),
          Offset(c.dx - nodeW * 0.5, c.dy),
          paint,
        );
      }
    }

    // Draw nodes.
    for (final n in nodes) {
      final center = centers[n.name]!;
      final rect = Rect.fromCenter(center: center, width: nodeW, height: nodeH);
      final borderColor = n.isMismatched
          ? MultipassColors.dangerRed
          : n.isModelHead
          ? MultipassColors.primaryGreen
          : MultipassColors.infoBlue;
      final fillColor = n.isMismatched
          ? MultipassColors.dangerRed.withAlpha(28)
          : n.isModelHead
          ? MultipassColors.primaryGreen.withAlpha(28)
          : Colors.white;

      canvas.drawRRect(
        RRect.fromRectAndRadius(rect, const Radius.circular(2)),
        Paint()..color = fillColor,
      );
      canvas.drawRRect(
        RRect.fromRectAndRadius(rect, const Radius.circular(2)),
        Paint()
          ..color = borderColor
          ..style = PaintingStyle.stroke
          ..strokeWidth = 1.4,
      );

      final tp = TextPainter(
        text: TextSpan(
          text: n.isModelHead ? '${n.name} *' : n.name,
          style: const TextStyle(
            fontFamily: 'UbuntuMono',
            fontSize: 11,
            color: Colors.black,
            fontWeight: FontWeight.bold,
          ),
        ),
        textDirection: TextDirection.ltr,
      )..layout(maxWidth: nodeW - 6);
      tp.paint(
        canvas,
        Offset(center.dx - tp.width / 2, center.dy - tp.height / 2),
      );
    }
  }

  @override
  bool shouldRepaint(covariant _SnapshotTreePainter oldDelegate) =>
      oldDelegate.nodes != nodes;
}
