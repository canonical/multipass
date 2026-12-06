import 'dart:async';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';

import '../client/studio_client.dart';
import '../src/rust/api.dart';
import '../theme.dart';

class ExecuteScreen extends StatefulWidget {
  const ExecuteScreen({
    super.key,
    required this.client,
    required this.onJobRunningChanged,
    this.onInspectArtifact,
  });

  final StudioClient client;
  final ValueChanged<bool> onJobRunningChanged;
  final ValueChanged<String>? onInspectArtifact;

  @override
  State<ExecuteScreen> createState() => _ExecuteScreenState();
}

class _ExecuteScreenState extends State<ExecuteScreen> {
  bool _useLiveCli = false;
  String _mode = 'run_once';
  final _repeatCtrl = TextEditingController(text: '3');
  String _onFailure = 'stop_session';
  String _cleanupPolicy = 'always';
  String _selectedFault = 'none';
  final _pacingCtrl = TextEditingController(text: '0');
  final _binaryCtrl = TextEditingController(text: '/snap/bin/multipass');

  BigInt? _activeJobId;
  JobProgressDto? _progress;
  JobTerminalDto? _lastTerminal;
  HistorySnapshotDto? _history;
  String? _error;
  Timer? _pollTimer;

  @override
  void initState() {
    super.initState();
    _loadHistory();
  }

  @override
  void dispose() {
    _pollTimer?.cancel();
    _repeatCtrl.dispose();
    _pacingCtrl.dispose();
    _binaryCtrl.dispose();
    super.dispose();
  }

  Future<void> _loadHistory() async {
    try {
      final hist = await widget.client.getHistory();
      if (!mounted) return;
      setState(() => _history = hist);
    } catch (_) {}
  }

  void _startPolling(BigInt jobId) {
    _pollTimer?.cancel();
    setState(() {
      _activeJobId = jobId;
      _lastTerminal = null;
      _error = null;
    });
    widget.onJobRunningChanged(true);
    _pollOnce();
    _pollTimer = Timer.periodic(
      const Duration(milliseconds: 80),
      (_) => _pollOnce(),
    );
  }

  Future<void> _pollOnce() async {
    final jobId = _activeJobId;
    if (jobId == null) return;
    try {
      final prog = await widget.client.getLiveProgress();
      final term = await widget.client.getJobResult(jobId);
      if (!mounted) return;
      if (term != null) {
        _pollTimer?.cancel();
        _pollTimer = null;
        widget.onJobRunningChanged(false);
        final hist = await widget.client.getHistory();
        if (!mounted) return;
        setState(() {
          _activeJobId = null;
          _lastTerminal = term;
          _history = hist;
        });
      } else if (prog != null && prog.jobId == jobId) {
        setState(() => _progress = prog);
      }
    } catch (e) {
      if (!mounted) return;
      setState(() => _error = e.toString());
    }
  }

  Future<void> _pickBinary() async {
    final file = await openFile();
    if (file == null || !mounted) return;
    setState(() => _binaryCtrl.text = file.path);
  }

  Future<void> _startExecution() async {
    final repeatCount = int.tryParse(_repeatCtrl.text.trim()) ?? 1;
    final pacingMs = int.tryParse(_pacingCtrl.text.trim()) ?? 0;
    if (repeatCount < 1) {
      setState(() => _error = 'Repeat count must be at least 1.');
      return;
    }

    if (!_useLiveCli) {
      try {
        final faultSel = _selectedFault == 'none'
            ? const FaultSelectionDto(mode: 'none', specificCliName: null)
            : FaultSelectionDto(
                mode: 'specific',
                specificCliName: _selectedFault,
              );
        final jobId = await widget.client.startSimulatorExecute(
          mode: _mode,
          repeatCount: repeatCount,
          onFailure: _onFailure,
          faultSelection: faultSel,
          pacingDelayMs: pacingMs.clamp(0, 5000),
        );
        if (!mounted) return;
        _startPolling(jobId);
      } catch (e) {
        if (!mounted) return;
        setState(() => _error = e.toString());
      }
      return;
    }

    // Live CLI path: Rust freezes the exact binary, plan, cleanup policy, budget, and plan_revision.
    try {
      final confirm = await widget.client.prepareLiveExecute(
        binaryPath: _binaryCtrl.text.trim(),
        mode: _mode,
        repeatCount: repeatCount,
        onFailure: _onFailure,
        cleanupPolicy: _cleanupPolicy,
      );
      if (!mounted) return;
      final approved = await showDialog<bool>(
        context: context,
        barrierDismissible: false,
        builder: (ctx) => AlertDialog(
          title: const Text('Confirm Live Multipass Execution'),
          content: SizedBox(
            width: 520,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Container(
                  width: double.infinity,
                  padding: const EdgeInsets.all(10),
                  decoration: BoxDecoration(
                    color: const Color(0xffFCEAEA),
                    border: Border.all(color: MultipassColors.dangerRed),
                  ),
                  child: Text(
                    confirm.warning,
                    style: const TextStyle(
                      color: MultipassColors.dangerRed,
                      fontWeight: FontWeight.bold,
                    ),
                  ),
                ),
                const SizedBox(height: 12),
                _ConfirmRow(
                  label: 'Binary',
                  value: confirm.binaryPath,
                  mono: true,
                ),
                const SizedBox(height: 6),
                _ConfirmRow(
                  label: 'Operation',
                  value: confirm.operationSummary,
                ),
                const SizedBox(height: 6),
                _ConfirmRow(label: 'Budget', value: confirm.budgetSummary),
                const SizedBox(height: 6),
                _ConfirmRow(
                  label: 'Plan revision',
                  value: '#${confirm.planRevision}',
                ),
              ],
            ),
          ),
          actions: [
            OutlinedButton(
              onPressed: () => Navigator.of(ctx).pop(false),
              child: const Text('Cancel'),
            ),
            TextButton(
              style: TextButton.styleFrom(
                backgroundColor: MultipassColors.dangerRed,
                foregroundColor: Colors.white,
              ),
              onPressed: () => Navigator.of(ctx).pop(true),
              child: const Text('Confirm & Wipe Instances'),
            ),
          ],
        ),
      );

      if (!mounted) return;
      if (approved == true) {
        final jobId = await widget.client.confirmLiveExecute(
          confirm.confirmationId,
        );
        if (!mounted) return;
        _startPolling(jobId);
      } else {
        await widget.client.cancelLiveExecute(confirm.confirmationId);
      }
    } catch (e) {
      if (!mounted) return;
      setState(() => _error = e.toString());
    }
  }

  @override
  Widget build(BuildContext context) {
    final faults = widget.client.listSimulatorFaults();
    final isRunning = _activeJobId != null;

    return Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _buildConfigCard(faults, isRunning),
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
                Expanded(flex: 6, child: _buildLivePreviewColumn(isRunning)),
                const VerticalDivider(width: 20),
                Expanded(flex: 4, child: _buildHistoryColumn()),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildConfigCard(List<String> faults, bool isRunning) {
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        border: Border.all(color: MultipassColors.borderSubtle),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 10,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              const Text(
                'Execute Test Plan',
                style: TextStyle(fontSize: 16, fontWeight: FontWeight.bold),
              ),
              ChoiceChip(
                label: const Text('Simulator'),
                selected: !_useLiveCli,
                onSelected: isRunning
                    ? null
                    : (_) => setState(() => _useLiveCli = false),
              ),
              ChoiceChip(
                label: const Text('Live CLI (Destructive)'),
                selected: _useLiveCli,
                onSelected: isRunning
                    ? null
                    : (_) => setState(() => _useLiveCli = true),
              ),
              const SizedBox(width: 8),
              SizedBox(
                width: 210,
                child: DropdownButtonFormField<String>(
                  initialValue: _mode,
                  isExpanded: true,
                  decoration: const InputDecoration(
                    labelText: 'Mode',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                  items: const [
                    DropdownMenuItem(
                      value: 'run_once',
                      child: Text('Run Once'),
                    ),
                    DropdownMenuItem(
                      value: 'repeat_n',
                      child: Text('Repeat N Times'),
                    ),
                  ],
                  onChanged: isRunning
                      ? null
                      : (v) {
                          if (v != null) setState(() => _mode = v);
                        },
                ),
              ),
              if (_mode == 'repeat_n')
                SizedBox(
                  width: 90,
                  child: TextField(
                    controller: _repeatCtrl,
                    enabled: !isRunning,
                    decoration: const InputDecoration(
                      labelText: 'Count',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                  ),
                ),
              SizedBox(
                width: 220,
                child: DropdownButtonFormField<String>(
                  initialValue: _onFailure,
                  isExpanded: true,
                  decoration: const InputDecoration(
                    labelText: 'On failure',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                  items: const [
                    DropdownMenuItem(
                      value: 'stop_session',
                      child: Text('Stop on failure'),
                    ),
                    DropdownMenuItem(
                      value: 'continue_next',
                      child: Text('Continue next'),
                    ),
                  ],
                  onChanged: isRunning
                      ? null
                      : (v) {
                          if (v != null) setState(() => _onFailure = v);
                        },
                ),
              ),
            ],
          ),
          const SizedBox(height: 10),
          Wrap(
            spacing: 10,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              if (!_useLiveCli) ...[
                SizedBox(
                  width: 260,
                  child: DropdownButtonFormField<String>(
                    initialValue: _selectedFault,
                    isExpanded: true,
                    decoration: const InputDecoration(
                      labelText: 'Simulator fault',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                    items: [
                      const DropdownMenuItem(
                        value: 'none',
                        child: Text('None (clean simulator)'),
                      ),
                      ...faults.map(
                        (f) => DropdownMenuItem(value: f, child: Text(f)),
                      ),
                    ],
                    onChanged: isRunning
                        ? null
                        : (v) {
                            if (v != null) setState(() => _selectedFault = v);
                          },
                  ),
                ),
                SizedBox(
                  width: 130,
                  child: TextField(
                    controller: _pacingCtrl,
                    enabled: !isRunning,
                    decoration: const InputDecoration(
                      labelText: 'Pacing (ms)',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                  ),
                ),
              ] else ...[
                SizedBox(
                  width: 300,
                  child: TextField(
                    controller: _binaryCtrl,
                    enabled: !isRunning,
                    decoration: const InputDecoration(
                      labelText: 'Multipass binary',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                  ),
                ),
                OutlinedButton.icon(
                  onPressed: isRunning ? null : _pickBinary,
                  icon: const Icon(Icons.folder_open_outlined, size: 16),
                  label: const Text('Browse...'),
                ),
                SizedBox(
                  width: 220,
                  child: DropdownButtonFormField<String>(
                    initialValue: _cleanupPolicy,
                    isExpanded: true,
                    decoration: const InputDecoration(
                      labelText: 'Cleanup policy',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                    items: const [
                      DropdownMenuItem(value: 'always', child: Text('Always')),
                      DropdownMenuItem(
                        value: 'on_success_only',
                        child: Text('On Success Only'),
                      ),
                      DropdownMenuItem(value: 'never', child: Text('Never')),
                    ],
                    onChanged: isRunning
                        ? null
                        : (v) {
                            if (v != null) setState(() => _cleanupPolicy = v);
                          },
                  ),
                ),
              ],
              TextButton.icon(
                onPressed: isRunning ? null : _startExecution,
                icon: const Icon(Icons.play_arrow, size: 18),
                label: Text(_useLiveCli ? 'Prepare Live Run...' : 'Run Plan'),
              ),
              if (isRunning) ...[
                OutlinedButton(
                  onPressed: () {
                    final id = _activeJobId;
                    if (id == null) return;
                    if (_progress?.paused == true) {
                      widget.client.resumeJob(id);
                    } else {
                      widget.client.pauseJob(id);
                    }
                  },
                  child: Text(_progress?.paused == true ? 'Resume' : 'Pause'),
                ),
                OutlinedButton(
                  onPressed: () {
                    final id = _activeJobId;
                    if (id != null) widget.client.stopJob(id);
                  },
                  child: const Text('Stop'),
                ),
              ],
            ],
          ),
        ],
      ),
    );
  }

  Widget _buildLivePreviewColumn(bool isRunning) {
    final prog = _progress;
    final term = _lastTerminal;
    final stepLabel = prog?.previewStepIndex != null
        ? 'Step #${prog!.previewStepIndex}'
        : 'No active command';

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Wrap(
          spacing: 8,
          runSpacing: 6,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            const Text(
              'Live Command Preview',
              style: TextStyle(fontSize: 14, fontWeight: FontWeight.bold),
            ),
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
              decoration: BoxDecoration(
                color: MultipassColors.surfaceSubtle,
                border: Border.all(color: MultipassColors.borderSubtle),
              ),
              child: Text(
                stepLabel,
                style: const TextStyle(
                  fontSize: 11.5,
                  fontFamily: 'UbuntuMono',
                ),
              ),
            ),
            if (prog?.observationStatus != null)
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
                decoration: BoxDecoration(
                  color: MultipassColors.infoBlue.withAlpha(24),
                  border: Border.all(color: MultipassColors.infoBlue),
                ),
                child: Text(
                  prog!.observationStatus!,
                  style: const TextStyle(
                    fontSize: 11.5,
                    color: MultipassColors.infoBlue,
                    fontWeight: FontWeight.bold,
                  ),
                ),
              ),
          ],
        ),
        const SizedBox(height: 6),
        if (prog != null)
          Text(
            '${prog.phaseLabel}: ${prog.detail} (${prog.completedUnits}/${prog.totalUnits})',
            style: const TextStyle(
              fontSize: 12.5,
              color: MultipassColors.textSecondary,
            ),
          )
        else if (term != null)
          Wrap(
            spacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(
                'Last run finished: ${term.status}',
                style: TextStyle(
                  fontWeight: FontWeight.bold,
                  color: term.status == 'Passed'
                      ? MultipassColors.primaryGreen
                      : MultipassColors.dangerRed,
                ),
              ),
              if (term.artifactId != null && widget.onInspectArtifact != null)
                OutlinedButton(
                  onPressed: () => widget.onInspectArtifact!(term.artifactId!),
                  child: const Text('Inspect in Results'),
                ),
            ],
          )
        else
          const Text(
            'Run the test plan to stream live stdout/stderr from the active mutation command.',
            style: TextStyle(
              fontSize: 12.5,
              color: MultipassColors.textSecondary,
            ),
          ),
        const SizedBox(height: 10),
        Expanded(
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(
                child: _OutputTailBox(
                  title: 'stdout (ephemeral tail, 8 KiB cap)',
                  content: prog?.liveStdoutTail ?? '',
                  accent: MultipassColors.primaryGreen,
                ),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: _OutputTailBox(
                  title: 'stderr (ephemeral tail, 8 KiB cap)',
                  content: prog?.liveStderrTail ?? '',
                  accent: MultipassColors.warningAmber,
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildHistoryColumn() {
    final hist = _history;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const Text(
          'Bounded Run History',
          style: TextStyle(fontSize: 14, fontWeight: FontWeight.bold),
        ),
        const SizedBox(height: 6),
        if (hist != null)
          Wrap(
            spacing: 6,
            runSpacing: 4,
            children: [
              _StatChip(label: 'Total: ${hist.totalRuns}'),
              _StatChip(
                label: 'Pass: ${hist.passedRuns}',
                color: MultipassColors.primaryGreen,
              ),
              _StatChip(
                label: 'Fail: ${hist.failedRuns}',
                color: MultipassColors.dangerRed,
              ),
              if (hist.infraErrorRuns > 0)
                _StatChip(
                  label: 'Infra: ${hist.infraErrorRuns}',
                  color: MultipassColors.warningAmber,
                ),
            ],
          ),
        const SizedBox(height: 8),
        Expanded(
          child: hist == null || hist.recentRuns.isEmpty
              ? Container(
                  alignment: Alignment.center,
                  decoration: BoxDecoration(
                    color: MultipassColors.surfaceSubtle,
                    border: Border.all(color: MultipassColors.borderSubtle),
                  ),
                  child: const Text(
                    'No runs recorded yet.',
                    style: TextStyle(color: MultipassColors.textSecondary),
                  ),
                )
              : ListView.separated(
                  itemCount: hist.recentRuns.length,
                  separatorBuilder: (_, _) => const SizedBox(height: 6),
                  itemBuilder: (context, idx) {
                    final entry =
                        hist.recentRuns[hist.recentRuns.length - 1 - idx];
                    final isPass = entry.status == 'Passed';
                    return Container(
                      padding: const EdgeInsets.all(10),
                      decoration: BoxDecoration(
                        border: Border.all(
                          color: isPass
                              ? MultipassColors.borderSubtle
                              : MultipassColors.dangerRed,
                        ),
                      ),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Row(
                            children: [
                              Expanded(
                                child: Text(
                                  '#${entry.runNumber} ${entry.testName}',
                                  style: const TextStyle(
                                    fontWeight: FontWeight.bold,
                                    fontSize: 13,
                                  ),
                                ),
                              ),
                              Text(
                                entry.status,
                                style: TextStyle(
                                  fontWeight: FontWeight.bold,
                                  fontSize: 12,
                                  color: isPass
                                      ? MultipassColors.primaryGreen
                                      : MultipassColors.dangerRed,
                                ),
                              ),
                            ],
                          ),
                          const SizedBox(height: 4),
                          Text(
                            'Cycle ${entry.cycle} · ${entry.executedSteps}/${entry.totalActions} steps · ${entry.totalDurationMs} ms',
                            style: const TextStyle(
                              fontSize: 11.5,
                              color: MultipassColors.textSecondary,
                            ),
                          ),
                          if (entry.artifactId != null &&
                              widget.onInspectArtifact != null) ...[
                            const SizedBox(height: 6),
                            OutlinedButton(
                              onPressed: () =>
                                  widget.onInspectArtifact!(entry.artifactId!),
                              child: const Text('Inspect'),
                            ),
                          ],
                        ],
                      ),
                    );
                  },
                ),
        ),
      ],
    );
  }
}

class _OutputTailBox extends StatelessWidget {
  const _OutputTailBox({
    required this.title,
    required this.content,
    required this.accent,
  });

  final String title;
  final String content;
  final Color accent;

  @override
  Widget build(BuildContext context) {
    return Container(
      decoration: BoxDecoration(
        border: Border.all(color: MultipassColors.borderSubtle),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
            decoration: BoxDecoration(
              color: MultipassColors.surfaceSubtle,
              border: Border(bottom: BorderSide(color: accent, width: 2)),
            ),
            child: Text(
              title,
              style: const TextStyle(fontSize: 12, fontWeight: FontWeight.bold),
            ),
          ),
          Expanded(
            child: Container(
              color: const Color(0xffFAFAFA),
              padding: const EdgeInsets.all(10),
              child: SingleChildScrollView(
                child: SelectableText(
                  content.isEmpty ? '(empty)' : content,
                  style: TextStyle(
                    fontFamily: 'UbuntuMono',
                    fontSize: 12,
                    color: content.isEmpty
                        ? MultipassColors.textSecondary
                        : Colors.black87,
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _ConfirmRow extends StatelessWidget {
  const _ConfirmRow({
    required this.label,
    required this.value,
    this.mono = false,
  });

  final String label;
  final String value;
  final bool mono;

  @override
  Widget build(BuildContext context) {
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SizedBox(
          width: 100,
          child: Text(
            '$label:',
            style: const TextStyle(
              fontWeight: FontWeight.bold,
              color: MultipassColors.textSecondary,
            ),
          ),
        ),
        Expanded(
          child: Text(
            value,
            style: TextStyle(fontFamily: mono ? 'UbuntuMono' : null),
          ),
        ),
      ],
    );
  }
}

class _StatChip extends StatelessWidget {
  const _StatChip({required this.label, this.color});

  final String label;
  final Color? color;

  @override
  Widget build(BuildContext context) {
    final c = color ?? MultipassColors.textSecondary;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
      decoration: BoxDecoration(
        color: c.withAlpha(20),
        border: Border.all(color: c),
      ),
      child: Text(
        label,
        style: TextStyle(color: c, fontSize: 11.5, fontWeight: FontWeight.bold),
      ),
    );
  }
}
