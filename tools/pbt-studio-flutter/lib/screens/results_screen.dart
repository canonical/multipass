import 'dart:async';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';

import '../client/studio_client.dart';
import '../src/rust/api.dart';
import '../theme.dart';
import '../widgets/diagrams.dart';

enum _ArtifactSlot { original, replay, minimized }

class ResultsScreen extends StatefulWidget {
  const ResultsScreen({
    super.key,
    required this.client,
    required this.onJobRunningChanged,
    this.initialTracePath,
    this.externalArtifactId,
    this.externalArtifactToken = 0,
  });

  final StudioClient client;
  final ValueChanged<bool> onJobRunningChanged;
  final String? initialTracePath;
  final String? externalArtifactId;
  final int externalArtifactToken;

  @override
  State<ResultsScreen> createState() => _ResultsScreenState();
}

class _ResultsScreenState extends State<ResultsScreen>
    with SingleTickerProviderStateMixin {
  late final TabController _tabController;
  StreamSubscription<StudioEventDto>? _eventSub;
  Timer? _recoveryTimer;

  ArtifactSummaryDto? _original;
  ArtifactSummaryDto? _replay;
  ArtifactSummaryDto? _minimized;
  ShrinkSummaryDto? _shrinkSummary;
  _ArtifactSlot _activeSlot = _ArtifactSlot.original;

  int? _selectedStepIndex;
  StepDetailDto? _stepDetail;

  String _faultMode = 'recorded'; // 'recorded' | 'none' | 'specific:<name>'
  BigInt? _activeJobId;
  JobProgressDto? _liveProgress;
  bool _stopRequested = false;
  bool _paused = false;
  String? _statusMessage;
  Color _statusColor = MultipassColors.infoBlue;

  @override
  void initState() {
    super.initState();
    _tabController = TabController(length: 2, vsync: this);
    _attachEventStream();
    if (widget.initialTracePath != null) {
      unawaited(_openPath(widget.initialTracePath!));
    }
  }

  @override
  void didUpdateWidget(covariant ResultsScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.externalArtifactId != null &&
        widget.externalArtifactToken != oldWidget.externalArtifactToken) {
      unawaited(_loadExternalArtifact(widget.externalArtifactId!));
    }
  }

  Future<void> _loadExternalArtifact(String artifactId) async {
    try {
      final summary = await widget.client.getArtifactSummary(artifactId);
      if (!mounted) return;
      setState(() {
        _original = summary;
        _replay = null;
        _minimized = null;
        _shrinkSummary = null;
        _activeSlot = _ArtifactSlot.original;
        _selectedStepIndex = summary.defaultSelectedStep;
        _stepDetail = null;
        _statusMessage = 'Loaded ${summary.label}';
        _statusColor = MultipassColors.infoBlue;
      });
      if (summary.defaultSelectedStep != null) {
        await _loadStepDetail(summary.artifactId, summary.defaultSelectedStep!);
      }
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _statusMessage = 'Failed to load artifact: $e';
        _statusColor = MultipassColors.dangerRed;
      });
    }
  }

  @override
  void dispose() {
    _recoveryTimer?.cancel();
    _eventSub?.cancel();
    _tabController.dispose();
    super.dispose();
  }

  void _attachEventStream() {
    _eventSub?.cancel();
    _eventSub = widget.client.subscribeEvents().listen((event) {
      if (!mounted) return;
      if (event.progress != null &&
          _activeJobId != null &&
          event.progress!.jobId == _activeJobId) {
        setState(() {
          _liveProgress = event.progress;
          _paused = event.progress!.paused;
          _stopRequested = event.progress!.stopRequested;
        });
      }
      if (event.terminal != null) {
        unawaited(_handleTerminal(event.terminal!));
      }
    });
  }

  ArtifactSummaryDto? get _activeDoc => switch (_activeSlot) {
    _ArtifactSlot.original => _original,
    _ArtifactSlot.replay => _replay ?? _original,
    _ArtifactSlot.minimized => _minimized ?? _original,
  };

  FaultSelectionDto _buildFaultSelection() {
    if (_faultMode == 'recorded') {
      return const FaultSelectionDto(mode: 'recorded', specificCliName: null);
    }
    if (_faultMode == 'none') {
      return const FaultSelectionDto(mode: 'none', specificCliName: null);
    }
    final name = _faultMode.replaceFirst('specific:', '');
    return FaultSelectionDto(mode: 'specific', specificCliName: name);
  }

  Future<void> _openTraceDialog() async {
    const typeGroup = XTypeGroup(label: 'Trace JSON', extensions: ['json']);
    final file = await openFile(acceptedTypeGroups: [typeGroup]);
    if (file != null) {
      await _openPath(file.path);
    }
  }

  Future<void> _openPath(String path) async {
    try {
      final doc = await widget.client.openTrace(path);
      await _setOriginal(doc);
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _statusMessage = 'Failed to open `$path`: $e';
        _statusColor = MultipassColors.dangerRed;
      });
    }
  }

  Future<void> _loadSample() async {
    try {
      final doc = await widget.client.loadSampleRestoreStaleHead();
      await _setOriginal(doc);
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _statusMessage = 'Failed to load sample: $e';
        _statusColor = MultipassColors.dangerRed;
      });
    }
  }

  Future<void> _setOriginal(ArtifactSummaryDto doc) async {
    setState(() {
      _original = doc;
      _replay = null;
      _minimized = null;
      _shrinkSummary = null;
      _activeSlot = _ArtifactSlot.original;
      _faultMode = 'recorded';
      _statusMessage = null;
      _selectedStepIndex = doc.defaultSelectedStep;
      _stepDetail = null;
    });
    if (doc.defaultSelectedStep != null) {
      await _loadStepDetail(doc.artifactId, doc.defaultSelectedStep!);
    }
  }

  Future<void> _loadStepDetail(String artifactId, int index) async {
    try {
      final detail = await widget.client.getStepDetail(artifactId, index);
      if (!mounted) return;
      setState(() {
        _selectedStepIndex = index;
        _stepDetail = detail;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _statusMessage = 'Failed to load step #$index: $e';
        _statusColor = MultipassColors.dangerRed;
      });
    }
  }

  Future<void> _startReplay() async {
    final orig = _original;
    if (orig == null || _activeJobId != null) return;
    try {
      final jobId = await widget.client.startReplay(
        orig.artifactId,
        _buildFaultSelection(),
      );
      _beginTrackingJob(jobId);
    } catch (e) {
      setState(() {
        _statusMessage = 'Cannot start replay: $e';
        _statusColor = MultipassColors.warningAmber;
      });
    }
  }

  Future<void> _startShrink() async {
    final orig = _original;
    if (orig == null || !orig.shrinkEligible || _activeJobId != null) return;
    try {
      final jobId = await widget.client.startShrink(
        orig.artifactId,
        _buildFaultSelection(),
        maxReplays: 200,
      );
      _beginTrackingJob(jobId);
    } catch (e) {
      setState(() {
        _statusMessage = 'Cannot start shrink: $e';
        _statusColor = MultipassColors.warningAmber;
      });
    }
  }

  void _beginTrackingJob(BigInt jobId) {
    setState(() {
      _activeJobId = jobId;
      _liveProgress = null;
      _paused = false;
      _stopRequested = false;
      _statusMessage = null;
    });
    widget.onJobRunningChanged(true);
    // Recoverable fallback: poll `getJobResult` periodically in case a fast simulator
    // job finishes before the stream event arrives.
    _recoveryTimer?.cancel();
    _recoveryTimer = Timer.periodic(const Duration(milliseconds: 120), (
      _,
    ) async {
      final id = _activeJobId;
      if (id == null) {
        _recoveryTimer?.cancel();
        return;
      }
      final res = await widget.client.getJobResult(id);
      if (res != null && mounted && _activeJobId == id) {
        await _handleTerminal(res);
      }
    });
  }

  Future<void> _handleTerminal(JobTerminalDto res) async {
    if (_activeJobId != res.jobId) return;
    _recoveryTimer?.cancel();
    setState(() {
      _activeJobId = null;
      _liveProgress = null;
      _paused = false;
      _stopRequested = false;
    });
    widget.onJobRunningChanged(false);

    if (res.kind == 'replay' && res.artifactId != null) {
      final doc = await widget.client.getArtifactSummary(res.artifactId!);
      if (!mounted) return;
      setState(() {
        _replay = doc;
        _activeSlot = _ArtifactSlot.replay;
        _selectedStepIndex = doc.defaultSelectedStep;
        if (res.expectedSignatureMatched == true) {
          _statusMessage =
              'Replay reproduced exact FailureSignature (fault: ${res.resolvedFault ?? "none"}).';
          _statusColor = MultipassColors.primaryGreen;
        } else if (doc.status == 'Passed') {
          _statusMessage =
              'Replay passed with fault `${res.resolvedFault ?? "none"}` (original trace preserved).';
          _statusColor = MultipassColors.infoBlue;
        } else {
          _statusMessage = 'Replay finished with status ${doc.status}.';
          _statusColor = MultipassColors.warningAmber;
        }
      });
      if (doc.defaultSelectedStep != null) {
        await _loadStepDetail(doc.artifactId, doc.defaultSelectedStep!);
      }
    } else if (res.kind == 'shrink') {
      _shrinkSummary = res.shrinkSummary;
      if (res.artifactId != null) {
        final doc = await widget.client.getArtifactSummary(res.artifactId!);
        if (!mounted) return;
        setState(() {
          _minimized = doc;
          _activeSlot = _ArtifactSlot.minimized;
          _selectedStepIndex = doc.defaultSelectedStep;
          final s = res.shrinkSummary;
          _statusMessage = s != null
              ? 'Shrunk ${s.originalActionCount} -> ${doc.actionCount} steps in ${s.replaysUsed} replay(s) (original trace preserved).'
              : 'Shrunk to ${doc.actionCount} steps.';
          _statusColor = MultipassColors.primaryGreen;
        });
        if (doc.defaultSelectedStep != null) {
          await _loadStepDetail(doc.artifactId, doc.defaultSelectedStep!);
        }
      } else {
        setState(() {
          _statusMessage =
              res.errorMessage ?? 'Shrink finished: ${res.status}.';
          _statusColor = MultipassColors.warningAmber;
        });
      }
    } else {
      setState(() {
        _statusMessage = res.errorMessage ?? 'Job error: ${res.status}';
        _statusColor = MultipassColors.dangerRed;
      });
    }
  }

  Future<void> _saveMinimized() async {
    final min = _minimized;
    if (min == null) return;
    final location = await getSaveLocation(
      suggestedName: 'minimized.json',
      acceptedTypeGroups: const [
        XTypeGroup(label: 'Trace JSON', extensions: ['json']),
      ],
    );
    if (location == null) return;
    try {
      await widget.client.saveArtifact(min.artifactId, location.path);
      if (!mounted) return;
      setState(() {
        _statusMessage = 'Saved minimized trace to `${location.path}`.';
        _statusColor = MultipassColors.primaryGreen;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _statusMessage = 'Failed to save minimized trace: $e';
        _statusColor = MultipassColors.dangerRed;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final doc = _activeDoc;
    final faults = widget.client.listSimulatorFaults();
    final busy = _activeJobId != null;

    return Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          // Top toolbar.
          Wrap(
            spacing: 10,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              TextButton(
                onPressed: _openTraceDialog,
                child: const Text('Open Trace...'),
              ),
              OutlinedButton(
                onPressed: _loadSample,
                child: const Text('Load Sample: restore-stale-head'),
              ),
              if (_original != null) ...[
                const SizedBox(width: 8),
                const Text(
                  'Simulator Fault:',
                  style: TextStyle(color: MultipassColors.textSecondary),
                ),
                DropdownButton<String>(
                  value: _faultMode,
                  items: [
                    DropdownMenuItem(
                      value: 'recorded',
                      child: Text(
                        'Recorded (${_original!.recordedFault ?? "none"})',
                      ),
                    ),
                    const DropdownMenuItem(
                      value: 'none',
                      child: Text('No fault (clean simulator)'),
                    ),
                    for (final f in faults)
                      DropdownMenuItem(value: 'specific:$f', child: Text(f)),
                  ],
                  onChanged: busy
                      ? null
                      : (v) {
                          if (v != null) setState(() => _faultMode = v);
                        },
                ),
                OutlinedButton(
                  onPressed: busy ? null : _startReplay,
                  child: const Text('Replay in Simulator'),
                ),
                Tooltip(
                  message:
                      _original!.shrinkDisabledReason ??
                      'Run 5-pass shrinker in Simulator',
                  child: OutlinedButton(
                    onPressed: (!busy && _original!.shrinkEligible)
                        ? _startShrink
                        : null,
                    child: const Text('Shrink Failure'),
                  ),
                ),
                if (_minimized != null)
                  TextButton(
                    onPressed: _saveMinimized,
                    child: const Text('Save Minimized Trace...'),
                  ),
              ],
            ],
          ),

          if (_original != null && (_replay != null || _minimized != null)) ...[
            const SizedBox(height: 10),
            Wrap(
              spacing: 8,
              children: [
                ChoiceChip(
                  label: Text('Original (${_original!.actionCount} steps)'),
                  selected: _activeSlot == _ArtifactSlot.original,
                  onSelected: (_) => _switchSlot(_ArtifactSlot.original),
                ),
                if (_replay != null)
                  ChoiceChip(
                    label: Text('Replay (${_replay!.status})'),
                    selected: _activeSlot == _ArtifactSlot.replay,
                    onSelected: (_) => _switchSlot(_ArtifactSlot.replay),
                  ),
                if (_minimized != null)
                  ChoiceChip(
                    label: Text('Minimized (${_minimized!.actionCount} steps)'),
                    selected: _activeSlot == _ArtifactSlot.minimized,
                    onSelected: (_) => _switchSlot(_ArtifactSlot.minimized),
                  ),
              ],
            ),
          ],

          if (busy) ...[const SizedBox(height: 10), _buildProgressBanner()],

          if (_statusMessage != null) ...[
            const SizedBox(height: 10),
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              decoration: BoxDecoration(
                color: _statusColor.withAlpha(20),
                border: Border.all(color: _statusColor),
                borderRadius: BorderRadius.circular(2),
              ),
              child: Text(
                _statusMessage!,
                style: TextStyle(color: _statusColor),
              ),
            ),
          ],

          if (doc == null)
            Expanded(
              child: Center(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    const Text(
                      'No Trace Loaded',
                      style: TextStyle(
                        fontSize: 20,
                        fontWeight: FontWeight.bold,
                      ),
                    ),
                    const SizedBox(height: 8),
                    const Text(
                      'Open a saved multipass-pbt TraceArtifact JSON file, or load the built-in restore-stale-head sample.',
                      style: TextStyle(color: MultipassColors.textSecondary),
                    ),
                    const SizedBox(height: 16),
                    TextButton(
                      onPressed: _loadSample,
                      child: const Text('Load Sample: restore-stale-head'),
                    ),
                  ],
                ),
              ),
            )
          else ...[
            const SizedBox(height: 10),
            _buildSummaryStrip(doc),
            if (doc.setupError != null) ...[
              const SizedBox(height: 8),
              _buildSetupErrorBanner(doc),
            ],
            const SizedBox(height: 10),
            Expanded(
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Expanded(flex: 4, child: _buildTimeline(doc)),
                  const VerticalDivider(width: 24),
                  Expanded(
                    flex: 6,
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        TabBar(
                          controller: _tabController,
                          isScrollable: true,
                          tabs: const [
                            Tab(text: 'Step Diagnosis & Diff'),
                            Tab(text: 'Command Timing & Stats'),
                          ],
                        ),
                        const SizedBox(height: 8),
                        Expanded(
                          child: TabBarView(
                            controller: _tabController,
                            children: [
                              _buildStepDetailPane(),
                              _buildTimingTablePane(doc),
                            ],
                          ),
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }

  Future<void> _switchSlot(_ArtifactSlot slot) async {
    setState(() {
      _activeSlot = slot;
      _stepDetail = null;
    });
    final doc = _activeDoc;
    if (doc != null && doc.defaultSelectedStep != null) {
      await _loadStepDetail(doc.artifactId, doc.defaultSelectedStep!);
    }
  }

  Widget _buildProgressBanner() {
    final p = _liveProgress;
    final jobId = _activeJobId!;
    return Container(
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(
        color: MultipassColors.surfaceSubtle,
        border: Border.all(color: MultipassColors.borderSubtle),
        borderRadius: BorderRadius.circular(2),
      ),
      child: Row(
        children: [
          const SizedBox(
            width: 16,
            height: 16,
            child: CircularProgressIndicator(strokeWidth: 2),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Text(
              p == null
                  ? 'Running job #$jobId...'
                  : '${p.phaseLabel} — ${p.detail}',
            ),
          ),
          if (_stopRequested)
            statusBadge(
              p?.isShrink == true
                  ? 'Stopping after current shrink replay...'
                  : 'Stopping after current command...',
              MultipassColors.warningAmber,
            )
          else ...[
            if (_paused)
              OutlinedButton(
                onPressed: () => widget.client.resumeJob(jobId),
                child: const Text('Resume'),
              )
            else
              OutlinedButton(
                onPressed: () => widget.client.pauseJob(jobId),
                child: const Text('Pause'),
              ),
            const SizedBox(width: 8),
            OutlinedButton(
              onPressed: () {
                setState(() => _stopRequested = true);
                unawaited(widget.client.stopJob(jobId));
              },
              child: const Text('Stop'),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildSummaryStrip(ArtifactSummaryDto doc) {
    final statusColor = switch (doc.status) {
      'Passed' => MultipassColors.primaryGreen,
      'Failed' => MultipassColors.dangerRed,
      'InfrastructureError' || 'Cancelled' => MultipassColors.warningAmber,
      _ => MultipassColors.textSecondary,
    };
    return Container(
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(
        color: MultipassColors.surfaceSubtle,
        border: Border.all(color: MultipassColors.borderSubtle),
        borderRadius: BorderRadius.circular(2),
      ),
      child: Wrap(
        spacing: 10,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text(
            doc.label,
            style: const TextStyle(fontWeight: FontWeight.bold, fontSize: 14),
          ),
          statusBadge(doc.status.toUpperCase(), statusColor),
          if (doc.failingStep != null)
            statusBadge(
              'Failed at Step #${doc.failingStep}',
              MultipassColors.dangerRed,
            ),
          if (doc.recordedFault != null)
            statusBadge(
              'Fault: ${doc.recordedFault}',
              MultipassColors.warningAmber,
            ),
          Text(
            'Executed: ${doc.executedCount}/${doc.actionCount} cmds',
            style: const TextStyle(color: MultipassColors.textSecondary),
          ),
          Text(
            'Trace total: ${doc.totalDurationMs} ms',
            style: const TextStyle(color: MultipassColors.textSecondary),
          ),
        ],
      ),
    );
  }

  Widget _buildSetupErrorBanner(ArtifactSummaryDto doc) {
    return Container(
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(
        color: MultipassColors.warningAmber.withAlpha(22),
        border: Border.all(color: MultipassColors.warningAmber, width: 1.2),
        borderRadius: BorderRadius.circular(2),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Text(
            'Setup Failure (0 executed steps)',
            style: TextStyle(
              fontWeight: FontWeight.bold,
              color: MultipassColors.warningAmber,
            ),
          ),
          const SizedBox(height: 4),
          Text(
            doc.setupError!,
            style: const TextStyle(fontFamily: 'UbuntuMono', fontSize: 12),
          ),
          if (doc.shrinkDisabledReason != null) ...[
            const SizedBox(height: 4),
            Text(
              doc.shrinkDisabledReason!,
              style: const TextStyle(
                fontStyle: FontStyle.italic,
                color: MultipassColors.textSecondary,
                fontSize: 12,
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildTimeline(ArtifactSummaryDto doc) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          'Execution Timeline (${doc.executedCount} / ${doc.actionCount} executed)',
          style: const TextStyle(fontWeight: FontWeight.bold, fontSize: 14),
        ),
        const SizedBox(height: 8),
        Expanded(
          child: ListView.separated(
            itemCount: doc.steps.length,
            separatorBuilder: (_, _) => const SizedBox(height: 6),
            itemBuilder: (context, idx) {
              final step = doc.steps[idx];
              final selected = _selectedStepIndex == step.index;
              final vColor = _verdictColor(step.verdict);
              return InkWell(
                onTap: () => _loadStepDetail(doc.artifactId, step.index),
                child: Container(
                  padding: const EdgeInsets.all(10),
                  decoration: BoxDecoration(
                    color: selected
                        ? MultipassColors.infoBlue.withAlpha(18)
                        : step.verdict == 'FAIL'
                        ? MultipassColors.dangerRed.withAlpha(14)
                        : Colors.white,
                    border: Border.all(
                      color: selected
                          ? MultipassColors.infoBlue
                          : step.verdict == 'FAIL'
                          ? MultipassColors.dangerRed
                          : MultipassColors.borderSubtle,
                      width: selected ? 1.8 : 1.0,
                    ),
                    borderRadius: BorderRadius.circular(2),
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Row(
                        children: [
                          Text(
                            '#${step.index}',
                            style: const TextStyle(
                              fontFamily: 'UbuntuMono',
                              fontWeight: FontWeight.bold,
                            ),
                          ),
                          const SizedBox(width: 8),
                          statusBadge(step.verdict, vColor),
                          const Spacer(),
                          Text(
                            'cmd: ${step.commandTime}',
                            style: const TextStyle(
                              fontFamily: 'UbuntuMono',
                              fontSize: 11.5,
                              color: MultipassColors.textSecondary,
                            ),
                          ),
                        ],
                      ),
                      const SizedBox(height: 4),
                      Text(
                        step.cliCommand,
                        style: const TextStyle(
                          fontFamily: 'UbuntuMono',
                          fontSize: 12,
                        ),
                      ),
                      const SizedBox(height: 3),
                      Text(
                        'Outcome: ${step.commandOutcome}',
                        style: const TextStyle(
                          fontSize: 11.5,
                          color: MultipassColors.textSecondary,
                        ),
                      ),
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

  Widget _buildStepDetailPane() {
    final step = _stepDetail;
    if (step == null) {
      return const Center(
        child: Text(
          'Select a step on the left to inspect.',
          style: TextStyle(color: MultipassColors.textSecondary),
        ),
      );
    }

    final expectedVms = step.expectedVms
        .map((v) => LifecycleVmItem(name: v.name, state: v.state))
        .toList();
    final observedVms = step.observedVms
        .map((v) => LifecycleVmItem(name: v.name, state: v.state))
        .toList();

    final vmSnapNames = <String>{
      for (final s in step.expectedSnapshots) s.vmName,
      for (final s in step.observedSnapshots) s.vmName,
    }.toList()..sort();

    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Container(
            padding: const EdgeInsets.all(10),
            decoration: BoxDecoration(
              color: MultipassColors.surfaceSubtle,
              border: Border.all(color: MultipassColors.borderSubtle),
              borderRadius: BorderRadius.circular(2),
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text(
                      'Step #${step.index}',
                      style: const TextStyle(
                        fontWeight: FontWeight.bold,
                        fontSize: 15,
                      ),
                    ),
                    statusBadge(
                      'Verdict: ${step.verdict}',
                      _verdictColor(step.verdict),
                    ),
                    statusBadge(
                      'Command: ${step.commandOutcome}',
                      MultipassColors.infoBlue,
                    ),
                  ],
                ),
                const SizedBox(height: 6),
                Text(
                  step.cliCommand,
                  style: const TextStyle(
                    fontFamily: 'UbuntuMono',
                    fontSize: 13,
                  ),
                ),
                const SizedBox(height: 6),
                Wrap(
                  spacing: 16,
                  runSpacing: 4,
                  children: [
                    Text(
                      'Command time: ${step.commandTime}',
                      style: const TextStyle(
                        fontSize: 12,
                        color: MultipassColors.textSecondary,
                      ),
                    ),
                    Text(
                      'Total step time: ${step.totalStepTime}',
                      style: const TextStyle(
                        fontSize: 12,
                        color: MultipassColors.textSecondary,
                      ),
                    ),
                    Text(
                      'Expected outcome: ${step.expectedOutcome}',
                      style: const TextStyle(
                        fontSize: 12,
                        color: MultipassColors.textSecondary,
                      ),
                    ),
                  ],
                ),
              ],
            ),
          ),

          if (step.explanations.isNotEmpty || step.adapterError != null) ...[
            const SizedBox(height: 10),
            Container(
              padding: const EdgeInsets.all(10),
              decoration: BoxDecoration(
                color: MultipassColors.dangerRed.withAlpha(18),
                border: Border.all(
                  color: MultipassColors.dangerRed,
                  width: 1.2,
                ),
                borderRadius: BorderRadius.circular(2),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text(
                    'Failure Diagnosis',
                    style: TextStyle(
                      fontWeight: FontWeight.bold,
                      color: MultipassColors.dangerRed,
                      fontSize: 14,
                    ),
                  ),
                  if (step.adapterError != null) ...[
                    const SizedBox(height: 4),
                    Text(step.adapterError!),
                  ],
                  for (final exp in step.explanations) ...[
                    const SizedBox(height: 6),
                    Text(
                      exp.headline,
                      style: const TextStyle(
                        fontWeight: FontWeight.bold,
                        fontSize: 13,
                      ),
                    ),
                    if (exp.inferredCause != null)
                      Text(
                        exp.inferredCause!,
                        style: const TextStyle(
                          fontStyle: FontStyle.italic,
                          color: MultipassColors.warningAmber,
                          fontSize: 12,
                        ),
                      ),
                    Text(
                      'Sources: ${exp.sources.join(", ")} | expected: ${exp.expectedRaw} | observed: ${exp.observedRaw}',
                      style: const TextStyle(
                        fontFamily: 'UbuntuMono',
                        fontSize: 11,
                        color: MultipassColors.textSecondary,
                      ),
                    ),
                  ],
                ],
              ),
            ),
          ],

          const SizedBox(height: 10),
          LifecycleDiagramCard(
            title: 'Expected Lifecycle State (Model)',
            vms: expectedVms,
          ),
          const SizedBox(height: 8),
          if (step.hasObservation)
            LifecycleDiagramCard(
              title: 'Observed Lifecycle State (Adapter)',
              vms: observedVms,
            )
          else
            Container(
              padding: const EdgeInsets.all(10),
              decoration: BoxDecoration(
                color: MultipassColors.surfaceSubtle,
                border: Border.all(color: MultipassColors.borderSubtle),
                borderRadius: BorderRadius.circular(2),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text(
                    'No observation recorded',
                    style: TextStyle(
                      fontWeight: FontWeight.bold,
                      color: MultipassColors.warningAmber,
                    ),
                  ),
                  if (step.noObservationReason != null)
                    Text(
                      step.noObservationReason!,
                      style: const TextStyle(
                        fontSize: 12,
                        color: MultipassColors.textSecondary,
                      ),
                    ),
                ],
              ),
            ),

          for (final vm in vmSnapNames) ...[
            const SizedBox(height: 8),
            SnapshotTreeDiagram(
              title: 'Expected Snapshot Ancestry ($vm; * = model head)',
              nodes: step.expectedSnapshots
                  .where((s) => s.vmName == vm)
                  .map(
                    (s) => SnapshotNodeItem(
                      vmName: s.vmName,
                      name: s.name,
                      parent: s.parent,
                      isModelHead: s.isModelHead,
                      isMismatched: s.isMismatched,
                    ),
                  )
                  .toList(),
            ),
            if (step.hasObservation) ...[
              const SizedBox(height: 6),
              SnapshotTreeDiagram(
                title:
                    'Observed Snapshot Ancestry ($vm; parent edges from Multipass)',
                nodes: step.observedSnapshots
                    .where((s) => s.vmName == vm)
                    .map(
                      (s) => SnapshotNodeItem(
                        vmName: s.vmName,
                        name: s.name,
                        parent: s.parent,
                        isModelHead: false,
                        isMismatched: s.isMismatched,
                      ),
                    )
                    .toList(),
              ),
            ],
          ],

          const SizedBox(height: 10),
          Container(
            padding: const EdgeInsets.all(10),
            decoration: BoxDecoration(
              color: MultipassColors.surfaceSubtle,
              border: Border.all(color: MultipassColors.borderSubtle),
              borderRadius: BorderRadius.circular(2),
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const Text(
                  'Command Receipt',
                  style: TextStyle(fontWeight: FontWeight.bold, fontSize: 13),
                ),
                const SizedBox(height: 4),
                if (step.receipt != null) ...[
                  Text(
                    'Exit code: ${step.receipt!.exitCode}  |  Command duration: ${step.receipt!.durationMs} ms',
                    style: const TextStyle(
                      fontFamily: 'UbuntuMono',
                      fontSize: 12,
                    ),
                  ),
                  if (step.receipt!.stderr.trim().isNotEmpty) ...[
                    const SizedBox(height: 4),
                    Text(
                      step.receipt!.stderr.trim(),
                      style: const TextStyle(
                        fontFamily: 'UbuntuMono',
                        fontSize: 11.5,
                        color: MultipassColors.warningAmber,
                      ),
                    ),
                  ],
                ] else
                  const Text(
                    'No command receipt recorded.',
                    style: TextStyle(color: MultipassColors.textSecondary),
                  ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildTimingTablePane(ArtifactSummaryDto doc) {
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (_shrinkSummary != null) ...[
            Text(
              '5-Pass Shrinker Summary: ${_shrinkSummary!.originalActionCount} -> ${_shrinkSummary!.finalActionCount ?? "—"} steps (${_shrinkSummary!.replaysUsed}/${_shrinkSummary!.maxReplays} replays)',
              style: const TextStyle(fontWeight: FontWeight.bold),
            ),
            const SizedBox(height: 8),
          ],
          DataTable(
            columns: const [
              DataColumn(label: Text('Command')),
              DataColumn(label: Text('Runs')),
              DataColumn(label: Text('Pass')),
              DataColumn(label: Text('Exp Rej')),
              DataColumn(label: Text('Fail')),
              DataColumn(label: Text('Cmd Avg')),
              DataColumn(label: Text('Total Step Avg')),
            ],
            rows: [
              for (final r in doc.timingRows)
                DataRow(
                  cells: [
                    DataCell(
                      Text(
                        r.family,
                        style: const TextStyle(fontFamily: 'UbuntuMono'),
                      ),
                    ),
                    DataCell(Text('${r.executions}')),
                    DataCell(Text('${r.passed}')),
                    DataCell(Text('${r.expectedRejections}')),
                    DataCell(Text('${r.failed}')),
                    DataCell(
                      Text(
                        r.cmdAvg,
                        style: const TextStyle(fontFamily: 'UbuntuMono'),
                      ),
                    ),
                    DataCell(
                      Text(
                        r.totalStepAvg,
                        style: const TextStyle(fontFamily: 'UbuntuMono'),
                      ),
                    ),
                  ],
                ),
            ],
          ),
        ],
      ),
    );
  }

  Color _verdictColor(String verdict) => switch (verdict) {
    'PASS' => MultipassColors.primaryGreen,
    'FAIL' => MultipassColors.dangerRed,
    'INFRA ERROR' => MultipassColors.warningAmber,
    _ => MultipassColors.textSecondary,
  };
}
