import 'dart:collection';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';

import '../client/studio_client.dart';
import '../src/rust/api.dart';
import '../theme.dart';
import '../widgets/diagrams.dart';

class PlanScreen extends StatefulWidget {
  const PlanScreen({
    super.key,
    required this.client,
    this.onSelectedTestChanged,
    this.refreshToken = 0,
  });

  final StudioClient client;
  final ValueChanged<int?>? onSelectedTestChanged;
  final int refreshToken;

  @override
  State<PlanScreen> createState() => _PlanScreenState();
}

class _PlanScreenState extends State<PlanScreen>
    with SingleTickerProviderStateMixin {
  late final TabController _builderTabs;
  PlanSnapshotDto? _snapshot;
  int? _selectedStepIndex;
  String? _error;
  bool _loading = true;

  // Generate Suite form state.
  final _seedCtrl = TextEditingController(text: '2026');
  final _countCtrl = TextEditingController(text: '2');
  final _stepsCtrl = TextEditingController(text: '12');
  String _strategy = 'coverage_guided';

  @override
  void initState() {
    super.initState();
    _builderTabs = TabController(length: 2, vsync: this);
    _loadSnapshot();
  }

  @override
  void didUpdateWidget(covariant PlanScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.refreshToken != widget.refreshToken) {
      _loadSnapshot(selectedIndex: _snapshot?.selectedTestIndex);
    }
  }

  @override
  void dispose() {
    _builderTabs.dispose();
    _seedCtrl.dispose();
    _countCtrl.dispose();
    _stepsCtrl.dispose();
    super.dispose();
  }

  Future<void> _loadSnapshot({int? selectedIndex}) async {
    try {
      final snap = await widget.client.getPlanSnapshot(
        selectedIndex: selectedIndex,
      );
      if (!mounted) return;
      _applySnapshot(snap);
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = e.toString();
        _loading = false;
      });
    }
  }

  void _applySnapshot(PlanSnapshotDto snap, {int? selectStep}) {
    final stepCount = snap.selectedTest?.steps.length ?? 0;
    int? nextStep = selectStep ?? _selectedStepIndex;
    if (stepCount == 0) {
      nextStep = null;
    } else if (nextStep != null && nextStep >= stepCount) {
      nextStep = stepCount - 1;
    }
    setState(() {
      _snapshot = snap;
      _selectedStepIndex = nextStep;
      _error = null;
      _loading = false;
    });
    widget.onSelectedTestChanged?.call(snap.selectedTestIndex);
  }

  Future<void> _runMutation(
    Future<PlanSnapshotDto> Function() action, {
    bool selectLastStep = false,
  }) async {
    try {
      final snap = await action();
      if (!mounted) return;
      final lastIdx =
          selectLastStep && (snap.selectedTest?.steps.isNotEmpty ?? false)
          ? snap.selectedTest!.steps.length - 1
          : null;
      _applySnapshot(snap, selectStep: lastIdx);
    } catch (e) {
      if (!mounted) return;
      setState(() => _error = e.toString());
    }
  }

  Future<void> _importTrace() async {
    const typeGroup = XTypeGroup(label: 'Trace JSON', extensions: ['json']);
    final file = await openFile(acceptedTypeGroups: [typeGroup]);
    if (file == null) return;
    await _runMutation(() => widget.client.importTraceIntoPlan(file.path));
  }

  Future<void> _saveSelectedPlan() async {
    final idx = _snapshot?.selectedTestIndex;
    if (idx == null) return;
    final loc = await getSaveLocation(
      suggestedName: 'planned_trace.json',
      acceptedTypeGroups: const [
        XTypeGroup(label: 'Trace JSON', extensions: ['json']),
      ],
    );
    if (loc == null) return;
    try {
      await widget.client.savePlannedTest(idx, loc.path);
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text('Saved planned trace to ${loc.path}')),
      );
    } catch (e) {
      if (!mounted) return;
      setState(() => _error = e.toString());
    }
  }

  Future<void> _generateSuite() async {
    final seed = BigInt.tryParse(_seedCtrl.text.trim());
    final count = int.tryParse(_countCtrl.text.trim());
    final steps = int.tryParse(_stepsCtrl.text.trim());
    if (seed == null || seed < BigInt.zero) {
      setState(() => _error = 'Base seed must be a non-negative integer.');
      return;
    }
    if (count == null || count < 1 || count > 100) {
      setState(() => _error = 'Test count must be between 1 and 100.');
      return;
    }
    if (steps == null || steps < 1 || steps > 200) {
      setState(() => _error = 'Steps per test must be between 1 and 200.');
      return;
    }
    await _runMutation(
      () => widget.client.generateSuiteIntoPlan(
        baseSeed: seed,
        count: count,
        stepsPerTest: steps,
        strategy: _strategy,
      ),
    );
  }

  Future<void> _openConfigureDialog(
    PlannedTestDetailDto detail,
    SchemaSuggestionDto schema,
  ) async {
    final configured = await showDialog<ActionSpecDto>(
      context: context,
      builder: (ctx) => _ConfigureActionDialog(
        client: widget.client,
        testIndex: detail.summary.index,
        initialAction: schema.probeAction,
        knownVmNames: detail.knownVmNames,
        knownSnapshots: detail.knownSnapshots,
      ),
    );
    if (configured == null) return;
    await _runMutation(
      () => widget.client.appendConfiguredAction(
        detail.summary.index,
        configured,
      ),
      selectLastStep: true,
    );
  }

  @override
  Widget build(BuildContext context) {
    if (_loading) {
      return const Center(child: CircularProgressIndicator());
    }
    final snap = _snapshot;
    if (snap == null) {
      return Center(child: Text(_error ?? 'Unable to load test plan.'));
    }

    final detail = snap.selectedTest;

    return Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _buildTopToolbar(snap),
          if (_error != null) ...[
            const SizedBox(height: 8),
            Container(
              padding: const EdgeInsets.all(10),
              decoration: BoxDecoration(
                color: const Color(0xffFCEAEA),
                border: Border.all(color: MultipassColors.dangerRed),
              ),
              child: Text(
                _error!,
                style: const TextStyle(color: MultipassColors.dangerRed),
              ),
            ),
          ],
          const SizedBox(height: 12),
          Expanded(
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                SizedBox(width: 260, child: _buildQueueColumn(snap)),
                const VerticalDivider(width: 20),
                Expanded(
                  flex: 5,
                  child: detail == null
                      ? const Center(
                          child: Text(
                            'Add a manual test or generate a suite to begin.',
                          ),
                        )
                      : _buildStepsAndPreviewColumn(detail),
                ),
                const VerticalDivider(width: 20),
                Expanded(
                  flex: 4,
                  child: _buildActionBuilderColumn(snap, detail),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildTopToolbar(PlanSnapshotDto snap) {
    return Wrap(
      spacing: 8,
      runSpacing: 8,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        TextButton.icon(
          onPressed: () => _runMutation(() => widget.client.addManualTest()),
          icon: const Icon(Icons.add, size: 16),
          label: const Text('Manual Test'),
        ),
        OutlinedButton.icon(
          onPressed: _importTrace,
          icon: const Icon(Icons.file_open_outlined, size: 16),
          label: const Text('Import Trace JSON...'),
        ),
        OutlinedButton.icon(
          onPressed: snap.selectedTestIndex != null ? _saveSelectedPlan : null,
          icon: const Icon(Icons.save_outlined, size: 16),
          label: const Text('Save Planned Trace...'),
        ),
        Container(
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
          decoration: BoxDecoration(
            color: MultipassColors.surfaceSubtle,
            border: Border.all(color: MultipassColors.borderSubtle),
          ),
          child: Text(
            'Plan rev #${snap.planRevision} · ${snap.tests.length} test(s)',
            style: const TextStyle(
              fontSize: 12,
              color: MultipassColors.textSecondary,
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildQueueColumn(PlanSnapshotDto snap) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          'Test Plan Queue (${snap.tests.length})',
          style: const TextStyle(fontSize: 14, fontWeight: FontWeight.bold),
        ),
        const SizedBox(height: 8),
        Expanded(
          child: ListView.separated(
            itemCount: snap.tests.length,
            separatorBuilder: (_, _) => const SizedBox(height: 8),
            itemBuilder: (context, index) {
              final test = snap.tests[index];
              final selected = snap.selectedTestIndex == index;
              final borderColor = !test.isValid
                  ? MultipassColors.dangerRed
                  : selected
                  ? MultipassColors.borderDark
                  : MultipassColors.borderSubtle;
              return InkWell(
                onTap: () => _loadSnapshot(selectedIndex: index),
                child: Container(
                  padding: const EdgeInsets.all(10),
                  decoration: BoxDecoration(
                    color: selected ? const Color(0xffF2F2F2) : Colors.white,
                    border: Border.all(
                      color: borderColor,
                      width: selected ? 1.5 : 1,
                    ),
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Row(
                        children: [
                          Expanded(
                            child: Text(
                              test.name,
                              style: const TextStyle(
                                fontWeight: FontWeight.bold,
                                fontSize: 13,
                              ),
                            ),
                          ),
                          IconButton(
                            tooltip: 'Duplicate test',
                            visualDensity: VisualDensity.compact,
                            iconSize: 16,
                            onPressed: () => _runMutation(
                              () => widget.client.duplicatePlannedTest(index),
                            ),
                            icon: const Icon(Icons.copy_outlined),
                          ),
                          IconButton(
                            tooltip: 'Remove test',
                            visualDensity: VisualDensity.compact,
                            iconSize: 16,
                            onPressed: () => _runMutation(
                              () => widget.client.removePlannedTest(index),
                            ),
                            icon: const Icon(Icons.delete_outline),
                          ),
                        ],
                      ),
                      const SizedBox(height: 4),
                      Wrap(
                        spacing: 6,
                        runSpacing: 4,
                        children: [
                          _Badge(
                            label: test.source,
                            color: MultipassColors.infoBlue,
                          ),
                          _Badge(
                            label: '${test.stepCount} step(s)',
                            color: MultipassColors.textSecondary,
                          ),
                          _Badge(
                            label: test.isValid
                                ? 'Valid'
                                : 'Illegal #${test.firstInvalidStep}',
                            color: test.isValid
                                ? MultipassColors.primaryGreen
                                : MultipassColors.dangerRed,
                          ),
                        ],
                      ),
                      if (test.generationSeed != null) ...[
                        const SizedBox(height: 4),
                        Text(
                          'Seed: ${test.generationSeed}',
                          style: const TextStyle(
                            fontSize: 11.5,
                            fontFamily: 'UbuntuMono',
                            color: MultipassColors.textSecondary,
                          ),
                        ),
                      ] else if (test.editedFromSeed != null) ...[
                        const SizedBox(height: 4),
                        Text(
                          'Edited (from seed ${test.editedFromSeed})',
                          style: const TextStyle(
                            fontSize: 11.5,
                            color: MultipassColors.warningAmber,
                            fontWeight: FontWeight.w500,
                          ),
                        ),
                      ],
                    ],
                  ),
                ),
              );
            },
          ),
        ),
      ],
    );
  }

  Widget _buildStepsAndPreviewColumn(PlannedTestDetailDto detail) {
    final selectedStep =
        _selectedStepIndex != null && _selectedStepIndex! < detail.steps.length
        ? detail.steps[_selectedStepIndex!]
        : null;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Wrap(
          spacing: 8,
          runSpacing: 6,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Text(
              'Steps — ${detail.summary.name}',
              style: const TextStyle(fontSize: 14, fontWeight: FontWeight.bold),
            ),
            if (detail.summary.editedFromSeed != null)
              const _Badge(
                label: 'Edited provenance',
                color: MultipassColors.warningAmber,
              ),
          ],
        ),
        if (!detail.summary.isValid &&
            detail.summary.firstInvalidReason != null) ...[
          const SizedBox(height: 8),
          Container(
            padding: const EdgeInsets.all(8),
            decoration: BoxDecoration(
              color: const Color(0xffFCEAEA),
              border: Border.all(color: MultipassColors.dangerRed),
            ),
            child: Text(
              'First illegal step #${detail.summary.firstInvalidStep}: '
              '${detail.summary.firstInvalidReason}',
              style: const TextStyle(
                color: MultipassColors.dangerRed,
                fontSize: 12.5,
              ),
            ),
          ),
        ],
        const SizedBox(height: 8),
        Expanded(
          flex: 6,
          child: detail.steps.isEmpty
              ? Container(
                  alignment: Alignment.center,
                  decoration: BoxDecoration(
                    color: MultipassColors.surfaceSubtle,
                    border: Border.all(color: MultipassColors.borderSubtle),
                  ),
                  child: const Padding(
                    padding: EdgeInsets.all(16),
                    child: Text(
                      'No steps yet. Use "+ Add" or "Configure" in the right panel to append actions.',
                      textAlign: TextAlign.center,
                    ),
                  ),
                )
              : ListView.separated(
                  itemCount: detail.steps.length,
                  separatorBuilder: (_, _) => const SizedBox(height: 6),
                  itemBuilder: (context, index) {
                    final step = detail.steps[index];
                    final selected = _selectedStepIndex == index;
                    final borderColor = !step.isLegal
                        ? MultipassColors.dangerRed
                        : step.predictionChangedFrom != null
                        ? MultipassColors.warningAmber
                        : selected
                        ? MultipassColors.borderDark
                        : MultipassColors.borderSubtle;
                    return InkWell(
                      onTap: () => setState(() => _selectedStepIndex = index),
                      child: Container(
                        padding: const EdgeInsets.all(10),
                        decoration: BoxDecoration(
                          color: selected
                              ? const Color(0xffF2F2F2)
                              : Colors.white,
                          border: Border.all(
                            color: borderColor,
                            width: selected ? 1.5 : 1,
                          ),
                        ),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Row(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                Text(
                                  '#${index.toString().padLeft(2, '0')}',
                                  style: const TextStyle(
                                    fontFamily: 'UbuntuMono',
                                    fontWeight: FontWeight.bold,
                                    fontSize: 12.5,
                                  ),
                                ),
                                const SizedBox(width: 8),
                                Expanded(
                                  child: Text(
                                    step.cliCommand,
                                    style: const TextStyle(
                                      fontFamily: 'UbuntuMono',
                                      fontSize: 12.5,
                                    ),
                                  ),
                                ),
                                IconButton(
                                  tooltip: 'Move up',
                                  visualDensity: VisualDensity.compact,
                                  iconSize: 16,
                                  onPressed: index > 0
                                      ? () => _runMutation(
                                          () => widget.client.movePlanStep(
                                            detail.summary.index,
                                            index,
                                            up: true,
                                          ),
                                        )
                                      : null,
                                  icon: const Icon(Icons.arrow_upward),
                                ),
                                IconButton(
                                  tooltip: 'Move down',
                                  visualDensity: VisualDensity.compact,
                                  iconSize: 16,
                                  onPressed: index + 1 < detail.steps.length
                                      ? () => _runMutation(
                                          () => widget.client.movePlanStep(
                                            detail.summary.index,
                                            index,
                                            up: false,
                                          ),
                                        )
                                      : null,
                                  icon: const Icon(Icons.arrow_downward),
                                ),
                                IconButton(
                                  tooltip: 'Remove step',
                                  visualDensity: VisualDensity.compact,
                                  iconSize: 16,
                                  onPressed: () => _runMutation(
                                    () => widget.client.removePlanStep(
                                      detail.summary.index,
                                      index,
                                    ),
                                  ),
                                  icon: const Icon(Icons.close),
                                ),
                              ],
                            ),
                            const SizedBox(height: 4),
                            Wrap(
                              spacing: 6,
                              runSpacing: 4,
                              children: [
                                _Badge(
                                  label: step.predictedOutcome,
                                  color: step.predictedOutcome == 'Success'
                                      ? MultipassColors.primaryGreen
                                      : MultipassColors.infoBlue,
                                ),
                                if (!step.isLegal)
                                  const _Badge(
                                    label: 'Illegal',
                                    color: MultipassColors.dangerRed,
                                  ),
                                if (step.predictionChangedFrom != null)
                                  _Badge(
                                    label:
                                        'Changed from ${step.predictionChangedFrom}',
                                    color: MultipassColors.warningAmber,
                                  ),
                              ],
                            ),
                            if (step.illegalReason != null) ...[
                              const SizedBox(height: 4),
                              Text(
                                step.illegalReason!,
                                style: const TextStyle(
                                  color: MultipassColors.dangerRed,
                                  fontSize: 12,
                                ),
                              ),
                            ],
                          ],
                        ),
                      ),
                    );
                  },
                ),
        ),
        const Divider(height: 20),
        Expanded(
          flex: 4,
          child: SingleChildScrollView(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Text(
                  selectedStep == null
                      ? 'Step State Preview (click any step above)'
                      : 'Predicted State After Step #${selectedStep.index.toString().padLeft(2, '0')}',
                  style: const TextStyle(
                    fontSize: 13.5,
                    fontWeight: FontWeight.bold,
                  ),
                ),
                const SizedBox(height: 8),
                if (selectedStep == null)
                  const Text(
                    'Select a step in the timeline above to inspect the predicted VM lifecycles and snapshot ancestry at that step.',
                    style: TextStyle(
                      fontSize: 12.5,
                      color: MultipassColors.textSecondary,
                    ),
                  )
                else ...[
                  LifecycleDiagramCard(
                    title: 'Predicted VM Lifecycles',
                    vms: selectedStep.predictedVms
                        .map(
                          (v) => LifecycleVmItem(name: v.name, state: v.state),
                        )
                        .toList(),
                  ),
                  const SizedBox(height: 8),
                  SnapshotTreeDiagram(
                    title: 'Predicted Snapshot Ancestry',
                    nodes: selectedStep.predictedSnapshots
                        .map(
                          (n) => SnapshotNodeItem(
                            vmName: n.vmName,
                            name: n.name,
                            parent: n.parent,
                            isModelHead: n.isModelHead,
                            isMismatched: n.isMismatched,
                          ),
                        )
                        .toList(),
                  ),
                ],
              ],
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildActionBuilderColumn(
    PlanSnapshotDto snap,
    PlannedTestDetailDto? detail,
  ) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        TabBar(
          controller: _builderTabs,
          isScrollable: true,
          tabs: const [
            Tab(text: 'Actions'),
            Tab(text: 'Generate Suite'),
          ],
        ),
        const SizedBox(height: 8),
        Expanded(
          child: TabBarView(
            controller: _builderTabs,
            children: [
              detail == null
                  ? const Center(child: Text('Select a test first.'))
                  : _buildGroupedSchemasTab(detail),
              _buildGenerateSuiteTab(snap),
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildGroupedSchemasTab(PlannedTestDetailDto detail) {
    final grouped = SplayTreeMap<String, List<SchemaSuggestionDto>>();
    for (final s in detail.legalNextSchemas) {
      grouped.putIfAbsent(s.family, () => []).add(s);
    }

    if (grouped.isEmpty) {
      return const Center(
        child: Text('No legal next schemas for current state.'),
      );
    }

    return ListView(
      children: grouped.entries.map((entry) {
        return Container(
          margin: const EdgeInsets.only(bottom: 8),
          decoration: BoxDecoration(
            border: Border.all(color: MultipassColors.borderSubtle),
          ),
          child: ExpansionTile(
            initiallyExpanded: entry.key == 'launch',
            expandedCrossAxisAlignment: CrossAxisAlignment.stretch,
            tilePadding: const EdgeInsets.symmetric(horizontal: 10),
            childrenPadding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
            title: Text(
              '${entry.key} (${entry.value.length})',
              style: const TextStyle(fontWeight: FontWeight.bold, fontSize: 13),
            ),
            children: entry.value.map((schema) {
              return Container(
                width: double.infinity,
                margin: const EdgeInsets.only(top: 6),
                padding: const EdgeInsets.all(8),
                decoration: BoxDecoration(
                  color: MultipassColors.surfaceSubtle,
                  border: Border.all(color: MultipassColors.borderSubtle),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Wrap(
                      spacing: 6,
                      runSpacing: 4,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        _Badge(
                          label: schema.scenarioClass,
                          color: schema.scenarioClass == 'Valid'
                              ? MultipassColors.primaryGreen
                              : schema.scenarioClass == 'Idempotent'
                              ? MultipassColors.infoBlue
                              : MultipassColors.warningAmber,
                        ),
                        Text(
                          schema.predictedOutcome,
                          style: const TextStyle(
                            fontSize: 11.5,
                            color: MultipassColors.textSecondary,
                          ),
                        ),
                      ],
                    ),
                    const SizedBox(height: 4),
                    Text(
                      schema.cliCommand,
                      style: const TextStyle(
                        fontFamily: 'UbuntuMono',
                        fontSize: 12,
                      ),
                    ),
                    const SizedBox(height: 6),
                    Wrap(
                      spacing: 8,
                      runSpacing: 6,
                      children: [
                        TextButton(
                          onPressed: () => _runMutation(
                            () => widget.client.appendRandomSchemaAction(
                              detail.summary.index,
                              schema.schemaIndex,
                            ),
                            selectLastStep: true,
                          ),
                          child: const Text('+ Add'),
                        ),
                        OutlinedButton(
                          onPressed: () => _openConfigureDialog(detail, schema),
                          child: const Text('Configure'),
                        ),
                      ],
                    ),
                  ],
                ),
              );
            }).toList(),
          ),
        );
      }).toList(),
    );
  }

  Widget _buildGenerateSuiteTab(PlanSnapshotDto snap) {
    final summary = snap.lastSuiteSummary;
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Text(
            'Generate Independent Suite',
            style: TextStyle(fontSize: 14, fontWeight: FontWeight.bold),
          ),
          const SizedBox(height: 4),
          const Text(
            'Each case uses an independent derived seed and fresh coverage tracker. Aggregated coverage is display-only.',
            style: TextStyle(
              fontSize: 12,
              color: MultipassColors.textSecondary,
            ),
          ),
          const SizedBox(height: 12),
          TextField(
            controller: _seedCtrl,
            decoration: const InputDecoration(
              labelText: 'Base seed (u64)',
              border: OutlineInputBorder(),
              isDense: true,
            ),
          ),
          const SizedBox(height: 10),
          Row(
            children: [
              Expanded(
                child: TextField(
                  controller: _countCtrl,
                  decoration: const InputDecoration(
                    labelText: 'Tests (1–100)',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: TextField(
                  controller: _stepsCtrl,
                  decoration: const InputDecoration(
                    labelText: 'Steps/test (1–200)',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 10),
          DropdownButtonFormField<String>(
            initialValue: _strategy,
            decoration: const InputDecoration(
              labelText: 'Exploration strategy',
              border: OutlineInputBorder(),
              isDense: true,
            ),
            items: const [
              DropdownMenuItem(
                value: 'coverage_guided',
                child: Text('CoverageGuided'),
              ),
              DropdownMenuItem(value: 'balanced', child: Text('Balanced')),
            ],
            onChanged: (v) {
              if (v != null) setState(() => _strategy = v);
            },
          ),
          const SizedBox(height: 12),
          TextButton.icon(
            onPressed: _generateSuite,
            icon: const Icon(Icons.auto_awesome_outlined, size: 16),
            label: const Text('Generate Suite'),
          ),
          if (summary != null) ...[
            const SizedBox(height: 12),
            Container(
              padding: const EdgeInsets.all(10),
              decoration: BoxDecoration(
                color: MultipassColors.surfaceSubtle,
                border: Border.all(color: MultipassColors.borderSubtle),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text(
                    'Last Suite Summary (Read-Only)',
                    style: TextStyle(
                      fontWeight: FontWeight.bold,
                      fontSize: 12.5,
                    ),
                  ),
                  const SizedBox(height: 4),
                  Text('Generated cases: ${summary.generatedCount}'),
                  Text('Total steps: ${summary.totalSteps}'),
                  Text(
                    'Unique atoms covered: ${summary.uniqueAtomsCovered} / ${summary.targetAtoms}',
                  ),
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }
}

class _ConfigureActionDialog extends StatefulWidget {
  const _ConfigureActionDialog({
    required this.client,
    required this.testIndex,
    required this.initialAction,
    required this.knownVmNames,
    required this.knownSnapshots,
  });

  final StudioClient client;
  final int testIndex;
  final ActionSpecDto initialAction;
  final List<String> knownVmNames;
  final List<String> knownSnapshots;

  @override
  State<_ConfigureActionDialog> createState() => _ConfigureActionDialogState();
}

class _ConfigureActionDialogState extends State<_ConfigureActionDialog> {
  late final TextEditingController _vmCtrl;
  late final TextEditingController _destCtrl;
  late final TextEditingController _targetsCtrl;
  late final TextEditingController _cpusCtrl;
  late final TextEditingController _memCtrl;
  late final TextEditingController _diskCtrl;
  late final TextEditingController _snapCtrl;
  late final TextEditingController _commentCtrl;
  late bool _targetAll;
  late bool _force;
  late bool _runningOnly;
  late bool _restart;
  late bool _destructive;

  ActionPreviewDto? _preview;
  String? _previewError;

  @override
  void initState() {
    super.initState();
    final a = widget.initialAction;
    _vmCtrl = TextEditingController(text: a.vm);
    _destCtrl = TextEditingController(text: a.destinationName ?? '');
    _targetsCtrl = TextEditingController(text: a.targetNames.join(', '));
    _cpusCtrl = TextEditingController(text: a.cpus.toString());
    _memCtrl = TextEditingController(text: a.memoryMib.toString());
    _diskCtrl = TextEditingController(text: a.diskMib.toString());
    _snapCtrl = TextEditingController(text: a.snapshotName ?? '');
    _commentCtrl = TextEditingController(text: a.comment ?? '');
    _targetAll = a.targetAll;
    _force = a.force;
    _runningOnly = a.runningOnly;
    _restart = a.restart;
    _destructive = a.destructive;
    _refreshPreview();
  }

  @override
  void dispose() {
    _vmCtrl.dispose();
    _destCtrl.dispose();
    _targetsCtrl.dispose();
    _cpusCtrl.dispose();
    _memCtrl.dispose();
    _diskCtrl.dispose();
    _snapCtrl.dispose();
    _commentCtrl.dispose();
    super.dispose();
  }

  ActionSpecDto _buildDto() {
    final targets = _targetsCtrl.text
        .split(',')
        .map((s) => s.trim())
        .where((s) => s.isNotEmpty)
        .toList();
    return ActionSpecDto(
      family: widget.initialAction.family,
      vm: _vmCtrl.text.trim(),
      destinationName: _destCtrl.text.trim().isEmpty
          ? null
          : _destCtrl.text.trim(),
      targetAll: _targetAll,
      targetNames: targets,
      cpus: int.tryParse(_cpusCtrl.text.trim()) ?? widget.initialAction.cpus,
      memoryMib:
          int.tryParse(_memCtrl.text.trim()) ?? widget.initialAction.memoryMib,
      diskMib:
          int.tryParse(_diskCtrl.text.trim()) ?? widget.initialAction.diskMib,
      force: _force,
      runningOnly: _runningOnly,
      snapshotName: _snapCtrl.text.trim().isEmpty
          ? null
          : _snapCtrl.text.trim(),
      comment: _commentCtrl.text.trim().isEmpty
          ? null
          : _commentCtrl.text.trim(),
      restart: _restart,
      destructive: _destructive,
    );
  }

  Future<void> _refreshPreview() async {
    try {
      final prev = await widget.client.previewConfiguredAction(
        widget.testIndex,
        _buildDto(),
      );
      if (!mounted) return;
      setState(() {
        _preview = prev;
        _previewError = null;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _preview = null;
        _previewError = e.toString();
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final fam = widget.initialAction.family;
    final isMultiTarget = const {
      'start',
      'stop',
      'suspend',
      'restart',
      'delete_instances',
    }.contains(fam);

    return AlertDialog(
      title: Text('Configure $fam action'),
      content: SizedBox(
        width: 520,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (!isMultiTarget) ...[
                TextField(
                  controller: _vmCtrl,
                  onChanged: (_) => _refreshPreview(),
                  decoration: InputDecoration(
                    labelText: fam == 'clone' ? 'Source VM name' : 'VM name',
                    helperText: widget.knownVmNames.isEmpty
                        ? null
                        : 'Known VMs: ${widget.knownVmNames.join(', ')}',
                    border: const OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
                const SizedBox(height: 10),
              ],
              if (fam == 'clone') ...[
                TextField(
                  controller: _destCtrl,
                  onChanged: (_) => _refreshPreview(),
                  decoration: const InputDecoration(
                    labelText: 'Destination VM name (optional)',
                    helperText: 'Leave blank to auto-name as <source>-cloneN',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
                const SizedBox(height: 10),
              ],
              if (isMultiTarget) ...[
                CheckboxListTile(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('Target --all instances'),
                  value: _targetAll,
                  onChanged: (v) {
                    setState(() => _targetAll = v ?? false);
                    _refreshPreview();
                  },
                ),
                if (!_targetAll) ...[
                  TextField(
                    controller: _targetsCtrl,
                    onChanged: (_) => _refreshPreview(),
                    decoration: InputDecoration(
                      labelText: 'Target VM names (comma-separated)',
                      helperText: widget.knownVmNames.isEmpty
                          ? null
                          : 'Known VMs: ${widget.knownVmNames.join(', ')}',
                      border: const OutlineInputBorder(),
                      isDense: true,
                    ),
                  ),
                  const SizedBox(height: 10),
                ],
              ],
              if (fam == 'launch') ...[
                Row(
                  children: [
                    Expanded(
                      child: TextField(
                        controller: _cpusCtrl,
                        onChanged: (_) => _refreshPreview(),
                        decoration: const InputDecoration(
                          labelText: 'CPUs',
                          border: OutlineInputBorder(),
                          isDense: true,
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: TextField(
                        controller: _memCtrl,
                        onChanged: (_) => _refreshPreview(),
                        decoration: const InputDecoration(
                          labelText: 'Memory (MiB)',
                          border: OutlineInputBorder(),
                          isDense: true,
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: TextField(
                        controller: _diskCtrl,
                        onChanged: (_) => _refreshPreview(),
                        decoration: const InputDecoration(
                          labelText: 'Disk (MiB)',
                          border: OutlineInputBorder(),
                          isDense: true,
                        ),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 10),
              ],
              if (fam == 'snapshot' ||
                  fam == 'restore' ||
                  fam == 'delete_snapshot') ...[
                TextField(
                  controller: _snapCtrl,
                  onChanged: (_) => _refreshPreview(),
                  decoration: InputDecoration(
                    labelText: fam == 'snapshot'
                        ? 'Snapshot name (optional)'
                        : 'Snapshot name',
                    helperText: widget.knownSnapshots.isEmpty
                        ? null
                        : 'Known: ${widget.knownSnapshots.join(', ')}',
                    border: const OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
                const SizedBox(height: 10),
              ],
              if (fam == 'snapshot') ...[
                TextField(
                  controller: _commentCtrl,
                  onChanged: (_) => _refreshPreview(),
                  decoration: const InputDecoration(
                    labelText: 'Comment (optional)',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
                CheckboxListTile(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('--restart after snapshot'),
                  value: _restart,
                  onChanged: (v) {
                    setState(() => _restart = v ?? false);
                    _refreshPreview();
                  },
                ),
              ],
              if (fam == 'restore')
                CheckboxListTile(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('--destructive'),
                  value: _destructive,
                  onChanged: (v) {
                    setState(() => _destructive = v ?? false);
                    _refreshPreview();
                  },
                ),
              if (fam == 'stop' ||
                  fam == 'delete_instances' ||
                  fam == 'delete_snapshot')
                CheckboxListTile(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('--force / --purge'),
                  value: _force,
                  onChanged: (v) {
                    setState(() => _force = v ?? false);
                    _refreshPreview();
                  },
                ),
              if (fam == 'restart')
                CheckboxListTile(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('Running only'),
                  value: _runningOnly,
                  onChanged: (v) {
                    setState(() => _runningOnly = v ?? false);
                    _refreshPreview();
                  },
                ),
              const SizedBox(height: 8),
              Container(
                padding: const EdgeInsets.all(10),
                decoration: BoxDecoration(
                  color: MultipassColors.surfaceSubtle,
                  border: Border.all(
                    color:
                        _previewError != null ||
                            (_preview != null && !_preview!.isLegal)
                        ? MultipassColors.dangerRed
                        : MultipassColors.borderSubtle,
                  ),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const Text(
                      'Live Prediction Preview',
                      style: TextStyle(
                        fontWeight: FontWeight.bold,
                        fontSize: 12,
                      ),
                    ),
                    const SizedBox(height: 4),
                    if (_previewError != null)
                      Text(
                        _previewError!,
                        style: const TextStyle(
                          color: MultipassColors.dangerRed,
                          fontSize: 12,
                        ),
                      )
                    else if (_preview != null) ...[
                      Text(
                        _preview!.cliCommand,
                        style: const TextStyle(
                          fontFamily: 'UbuntuMono',
                          fontSize: 12,
                        ),
                      ),
                      const SizedBox(height: 4),
                      Text(
                        'Outcome: ${_preview!.predictedOutcome} · '
                        '${_preview!.isLegal ? 'Legal' : 'Illegal: ${_preview!.illegalReason}'}',
                        style: TextStyle(
                          fontSize: 12,
                          color: _preview!.isLegal
                              ? MultipassColors.primaryGreen
                              : MultipassColors.dangerRed,
                        ),
                      ),
                    ],
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
      actions: [
        OutlinedButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        TextButton(
          onPressed: _previewError == null
              ? () => Navigator.of(context).pop(_buildDto())
              : null,
          child: const Text('Add Step'),
        ),
      ],
    );
  }
}

class _Badge extends StatelessWidget {
  const _Badge({required this.label, required this.color});

  final String label;
  final Color color;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
      decoration: BoxDecoration(
        color: color.withAlpha(24),
        border: Border.all(color: color),
      ),
      child: Text(
        label,
        style: TextStyle(
          color: color,
          fontSize: 11,
          fontWeight: FontWeight.bold,
        ),
      ),
    );
  }
}
