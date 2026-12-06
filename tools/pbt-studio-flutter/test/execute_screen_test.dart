import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:pbt_studio_flutter/client/studio_client.dart';
import 'package:pbt_studio_flutter/main.dart';
import 'package:pbt_studio_flutter/src/rust/api.dart';

class _ExecuteMockClient implements StudioClient {
  final _events = StreamController<StudioEventDto>.broadcast();
  int confirmCalls = 0;
  int cancelCalls = 0;
  bool jobRunning = false;

  static const _defaultConfig = ModelConfigDto(
    pinnedImage: 'noble',
    maxInstances: 3,
    maxRunningInstances: 2,
    minCpus: 1,
    maxCpus: 2,
    minMemoryMib: 768,
    maxMemoryMib: 2048,
    minDiskMib: 5120,
    maxDiskMib: 10240,
    resourceStepMib: 256,
    maxSnapshotsPerVm: 4,
    enableMultiTarget: true,
    supportsSuspend: true,
    supportsSnapshots: true,
    includeIdempotent: true,
    includeNegative: true,
    validationError: null,
  );

  @override
  List<String> listSimulatorFaults() => const ['restore-stale-head'];

  @override
  Future<BigInt> startSimulatorExecute({
    required String mode,
    required int repeatCount,
    required String onFailure,
    required FaultSelectionDto faultSelection,
    int pacingDelayMs = 0,
  }) async {
    jobRunning = true;
    return BigInt.from(7);
  }

  @override
  Future<LiveConfirmDto> prepareLiveExecute({
    required String binaryPath,
    required String mode,
    required int repeatCount,
    required String onFailure,
    required String cleanupPolicy,
  }) async => LiveConfirmDto(
    confirmationId: 'live-confirm-42',
    binaryPath: binaryPath,
    operationSummary: 'Execute 1 planned test(s) (2 steps/cycle, Run Once)',
    budgetSummary: '1 cycle(s), cleanup=Always, on_failure=StopSession',
    warning: 'This operation deletes all Multipass instances.',
    planRevision: BigInt.from(5),
  );

  @override
  Future<BigInt> confirmLiveExecute(String confirmationId) async {
    confirmCalls++;
    jobRunning = true;
    return BigInt.from(9);
  }

  @override
  Future<bool> cancelLiveExecute(String confirmationId) async {
    cancelCalls++;
    return true;
  }

  @override
  Future<JobProgressDto?> getLiveProgress() async {
    if (!jobRunning) return null;
    return JobProgressDto(
      jobId: BigInt.from(9),
      isShrink: false,
      phaseLabel: 'Observing state',
      detail: 'Collecting post-step observation',
      completedUnits: 0,
      totalUnits: 2,
      bestShrinkLen: null,
      paused: false,
      stopRequested: false,
      liveStdoutTail: 'Launched: pbt-vm1\nSTDOUT_LIVE_MARKER\n',
      liveStderrTail: 'STDERR_LIVE_MARKER\n',
      observationStatus: 'Observing state after step #0...',
      previewStepIndex: 0,
    );
  }

  @override
  Future<JobTerminalDto?> getJobResult(BigInt jobId) async => null;

  @override
  Future<HistorySnapshotDto> getHistory() async => const HistorySnapshotDto(
    totalRuns: 1,
    passedRuns: 1,
    failedRuns: 0,
    infraErrorRuns: 0,
    cancelledRuns: 0,
    recentRuns: [],
    retainedFailures: [],
  );

  @override
  Future<PlanSnapshotDto> getPlanSnapshot({int? selectedIndex}) async =>
      PlanSnapshotDto(
        planRevision: BigInt.from(5),
        tests: const [],
        selectedTestIndex: null,
        selectedTest: null,
        lastSuiteSummary: null,
        defaultConfig: _defaultConfig,
      );

  @override
  Future<PlanSnapshotDto> addManualTest({String? name}) => getPlanSnapshot();

  @override
  Future<PlanSnapshotDto> importTraceIntoPlan(String path) => getPlanSnapshot();

  @override
  Future<PlanSnapshotDto> duplicatePlannedTest(int testIndex) =>
      getPlanSnapshot();

  @override
  Future<PlanSnapshotDto> removePlannedTest(int testIndex) => getPlanSnapshot();

  @override
  Future<PlanSnapshotDto> generateSuiteIntoPlan({
    required BigInt baseSeed,
    required int count,
    required int stepsPerTest,
    required String strategy,
  }) => getPlanSnapshot();

  @override
  Future<PlanSnapshotDto> appendRandomSchemaAction(
    int testIndex,
    int schemaIndex,
  ) => getPlanSnapshot();

  @override
  Future<PlanSnapshotDto> appendConfiguredAction(
    int testIndex,
    ActionSpecDto action,
  ) => getPlanSnapshot();

  @override
  Future<ActionPreviewDto> previewConfiguredAction(
    int testIndex,
    ActionSpecDto action,
  ) async => const ActionPreviewDto(
    cliCommand: 'multipass launch',
    predictedOutcome: 'Success',
    isLegal: true,
    illegalReason: null,
  );

  @override
  Future<PlanSnapshotDto> movePlanStep(
    int testIndex,
    int stepIndex, {
    required bool up,
  }) => getPlanSnapshot();

  @override
  Future<PlanSnapshotDto> removePlanStep(int testIndex, int stepIndex) =>
      getPlanSnapshot();

  @override
  Future<void> savePlannedTest(int testIndex, String path) async {}

  @override
  Future<ModelConfigDto> getDefaultModelConfig() async => _defaultConfig;

  @override
  Future<ModelConfigDto> setDefaultModelConfig(ModelConfigDto config) async =>
      config;

  @override
  Future<ModelConfigDto> resetDefaultModelConfig() async => _defaultConfig;

  @override
  Future<PlanSnapshotDto> applyModelConfigToTest(
    int testIndex,
    ModelConfigDto config,
  ) => getPlanSnapshot();

  @override
  Future<PlanSnapshotDto> applyModelConfigToAllTests(ModelConfigDto config) =>
      getPlanSnapshot();

  @override
  Future<ArtifactSummaryDto> openTrace(String path) =>
      throw UnimplementedError();

  @override
  Future<ArtifactSummaryDto> loadSampleRestoreStaleHead() =>
      throw UnimplementedError();

  @override
  Future<ArtifactSummaryDto> generateSeededTrace(BigInt seed, int steps) =>
      throw UnimplementedError();

  @override
  Future<ArtifactSummaryDto> getArtifactSummary(String artifactId) =>
      throw UnimplementedError();

  @override
  Future<StepDetailDto> getStepDetail(String artifactId, int stepIndex) =>
      throw UnimplementedError();

  @override
  Future<void> saveArtifact(String artifactId, String path) async {}

  @override
  Future<BigInt> startReplay(
    String artifactId,
    FaultSelectionDto faultSelection, {
    int pacingDelayMs = 0,
  }) async => BigInt.one;

  @override
  Future<BigInt> startShrink(
    String artifactId,
    FaultSelectionDto faultSelection, {
    int maxReplays = 200,
  }) async => BigInt.two;

  @override
  Future<bool> pauseJob(BigInt jobId) async => true;

  @override
  Future<bool> resumeJob(BigInt jobId) async => true;

  @override
  Future<bool> stopJob(BigInt jobId) async => true;

  @override
  Stream<StudioEventDto> subscribeEvents() => _events.stream;

  @override
  Future<void> shutdown() async {
    await _events.close();
  }
}

void main() {
  testWidgets(
    'ExecuteScreen renders frozen Live CLI confirmation and separate stdout/stderr + observation_status at 1.0x and 1.3x',
    (tester) async {
      tester.view.physicalSize = const Size(1440, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      for (final scale in [1.0, 1.3]) {
        final client = _ExecuteMockClient();
        await tester.pumpWidget(
          MediaQuery(
            data: MediaQueryData(textScaler: TextScaler.linear(scale)),
            child: PbtStudioApp(key: ValueKey(scale), client: client),
          ),
        );
        await tester.pumpAndSettle();

        // Switch to Execute tab.
        await tester.tap(find.text('Execute'));
        await tester.pumpAndSettle();

        // Select Live CLI and prepare -> verify destructive warning & Cancel path.
        await tester.tap(find.text('Live CLI (Destructive)'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Prepare Live Run...'));
        await tester.pumpAndSettle();

        expect(
          find.text('This operation deletes all Multipass instances.'),
          findsOneWidget,
        );
        await tester.tap(find.text('Cancel'));
        await tester.pumpAndSettle();
        expect(client.cancelCalls, 1);
        expect(client.confirmCalls, 0);

        // Prepare again and Confirm -> renders separate stdout/stderr tails and observation_status.
        await tester.tap(find.text('Prepare Live Run...'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Confirm & Wipe Instances'));
        await tester.pump(const Duration(milliseconds: 120));

        expect(client.confirmCalls, 1);
        expect(find.text('Step #0'), findsOneWidget);
        expect(find.text('Observing state after step #0...'), findsOneWidget);
        expect(
          find.text('Launched: pbt-vm1\nSTDOUT_LIVE_MARKER\n'),
          findsOneWidget,
        );
        expect(find.text('STDERR_LIVE_MARKER\n'), findsOneWidget);

        // Dispose cleanly before next iteration so periodic timer stops.
        await tester.pumpWidget(const SizedBox.shrink());
        await tester.pump();
      }
    },
  );
}
