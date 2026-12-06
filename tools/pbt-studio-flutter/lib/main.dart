import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:window_manager/window_manager.dart';

import 'client/studio_client.dart';
import 'screens/execute_screen.dart';
import 'screens/options_screen.dart';
import 'screens/plan_screen.dart';
import 'screens/results_screen.dart';
import 'src/rust/api.dart';
import 'theme.dart';
import 'widgets/sidebar.dart';

Future<void> main(List<String> args) async {
  // Headless packaged-bundle self-test mode: verifies production sibling `.so` lookup
  // without `LD_LIBRARY_PATH`, `u64::MAX` BigInt round-trip, restore-stale-head diagnosis,
  // recoverable replay, shrink, save, and clean async shutdown().
  if (args.length == 2 && args[0] == '--self-test-m1') {
    await _runPackagedSelfTest(args[1]);
    exit(0);
  }

  WidgetsFlutterBinding.ensureInitialized();
  await windowManager.ensureInitialized();
  await windowManager.setPreventClose(true);

  const windowOptions = WindowOptions(
    size: Size(1360, 860),
    minimumSize: Size(960, 620),
    center: true,
    title: 'Multipass PBT Studio',
  );
  await windowManager.waitUntilReadyToShow(windowOptions, () async {
    await windowManager.show();
    await windowManager.focus();
  });

  final client = await FfiStudioClient.create();
  final initialTrace = args.isNotEmpty ? args.first : null;
  runApp(
    PbtStudioApp(
      client: client,
      initialTracePath: initialTrace,
      manageWindowClose: true,
    ),
  );
}

Future<void> _runPackagedSelfTest(String outMinimizedPath) async {
  final client = await FfiStudioClient.create();

  // 1. Verify u64::MAX (18446744073709551615) lossless BigInt round-trip across real FFI.
  final maxSeed = BigInt.parse('18446744073709551615');
  final seeded = await client.generateSeededTrace(maxSeed, 4);
  if (seeded.generationSeed != maxSeed) {
    stderr.writeln(
      'u64::MAX seed mismatch: expected $maxSeed, got ${seeded.generationSeed}',
    );
    exit(2);
  }

  // 2. Open restore-stale-head sample and verify plain-English parent mismatch.
  final sample = await client.loadSampleRestoreStaleHead();
  final step5 = await client.getStepDetail(sample.artifactId, 5);
  final hasParentDiagnosis = step5.explanations.any(
    (e) =>
        e.headline ==
        'Snapshot `s3` on `vm1`: expected parent `s1`, observed `s2`.',
  );
  if (!hasParentDiagnosis) {
    stderr.writeln('Missing expected restore-stale-head parent diagnosis');
    exit(3);
  }

  // 3. Replay with recorded fault and recover result via getJobResult (no stream attached).
  final replayJob = await client.startReplay(
    sample.artifactId,
    const FaultSelectionDto(mode: 'recorded', specificCliName: null),
  );
  final replayRes = await _pollJobResult(client, replayJob);
  if (replayRes.expectedSignatureMatched != true) {
    stderr.writeln('Replay did not reproduce original FailureSignature');
    exit(4);
  }

  // 4. Shrink and save minimized trace to `outMinimizedPath`.
  final shrinkJob = await client.startShrink(
    sample.artifactId,
    const FaultSelectionDto(mode: 'recorded', specificCliName: null),
    maxReplays: 100,
  );
  final shrinkRes = await _pollJobResult(client, shrinkJob);
  if (shrinkRes.status != 'Minimized' || shrinkRes.artifactId == null) {
    stderr.writeln('Shrink failed: ${shrinkRes.status}');
    exit(5);
  }
  await client.saveArtifact(shrinkRes.artifactId!, outMinimizedPath);

  // 5. Explicit async shutdown().
  await client.shutdown();
  stdout.writeln('SELF_TEST_M1_OK');
}

Future<JobTerminalDto> _pollJobResult(StudioClient client, BigInt jobId) async {
  final deadline = DateTime.now().add(const Duration(seconds: 15));
  while (DateTime.now().isBefore(deadline)) {
    final res = await client.getJobResult(jobId);
    if (res != null) return res;
    await Future<void>.delayed(const Duration(milliseconds: 20));
  }
  throw StateError('Timed out waiting for job $jobId');
}

class PbtStudioApp extends StatelessWidget {
  const PbtStudioApp({
    super.key,
    required this.client,
    this.initialTracePath,
    this.manageWindowClose = false,
  });

  final StudioClient client;
  final String? initialTracePath;
  final bool manageWindowClose;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'Multipass PBT Studio',
      theme: multipassStudioTheme,
      debugShowCheckedModeBanner: false,
      home: _StudioShell(
        client: client,
        initialTracePath: initialTracePath,
        manageWindowClose: manageWindowClose,
      ),
    );
  }
}

class _StudioShell extends StatefulWidget {
  const _StudioShell({
    required this.client,
    required this.manageWindowClose,
    this.initialTracePath,
  });

  final StudioClient client;
  final String? initialTracePath;
  final bool manageWindowClose;

  @override
  State<_StudioShell> createState() => _StudioShellState();
}

class _StudioShellState extends State<_StudioShell> with WindowListener {
  late StudioNavTab _tab;
  bool _jobRunning = false;
  bool _closeDialogShowing = false;
  int? _selectedPlanTestIndex = 0;
  int _planRefreshToken = 0;
  String? _inspectedArtifactId;
  int _inspectedArtifactToken = 0;

  @override
  void initState() {
    super.initState();
    _tab = widget.initialTracePath != null
        ? StudioNavTab.results
        : StudioNavTab.plan;
    if (widget.manageWindowClose) {
      windowManager.addListener(this);
    }
  }

  @override
  void dispose() {
    if (widget.manageWindowClose) {
      windowManager.removeListener(this);
    }
    super.dispose();
  }

  @override
  Future<void> onWindowClose() async {
    if (!_jobRunning) {
      await widget.client.shutdown();
      await windowManager.destroy();
      return;
    }
    if (_closeDialogShowing || !mounted) return;
    _closeDialogShowing = true;
    final stopAndExit = await showDialog<bool>(
      context: context,
      barrierDismissible: false,
      builder: (ctx) => AlertDialog(
        title: const Text('Job Running'),
        content: const Text(
          'A job is currently running. Stop after the current command and exit?',
        ),
        actions: [
          OutlinedButton(
            onPressed: () => Navigator.of(ctx).pop(false),
            child: const Text('Keep running'),
          ),
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(true),
            child: const Text('Stop and exit'),
          ),
        ],
      ),
    );
    _closeDialogShowing = false;
    if (stopAndExit == true) {
      await widget.client.shutdown();
      await windowManager.destroy();
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      body: Row(
        children: [
          StudioSideBar(
            selected: _tab,
            jobRunning: _jobRunning,
            onSelect: (t) => setState(() => _tab = t),
          ),
          Expanded(
            child: IndexedStack(
              index: switch (_tab) {
                StudioNavTab.results => 0,
                StudioNavTab.plan => 1,
                StudioNavTab.execute => 2,
                StudioNavTab.options => 3,
              },
              children: [
                ResultsScreen(
                  client: widget.client,
                  initialTracePath: widget.initialTracePath,
                  externalArtifactId: _inspectedArtifactId,
                  externalArtifactToken: _inspectedArtifactToken,
                  onJobRunningChanged: (running) =>
                      setState(() => _jobRunning = running),
                ),
                PlanScreen(
                  client: widget.client,
                  refreshToken: _planRefreshToken,
                  onSelectedTestChanged: (idx) =>
                      setState(() => _selectedPlanTestIndex = idx),
                ),
                ExecuteScreen(
                  client: widget.client,
                  onJobRunningChanged: (running) =>
                      setState(() => _jobRunning = running),
                  onInspectArtifact: (artifactId) => setState(() {
                    _inspectedArtifactId = artifactId;
                    _inspectedArtifactToken++;
                    _tab = StudioNavTab.results;
                  }),
                ),
                OptionsScreen(
                  client: widget.client,
                  selectedPlanTestIndex: _selectedPlanTestIndex,
                  onPlanConfigApplied: () =>
                      setState(() => _planRefreshToken++),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
