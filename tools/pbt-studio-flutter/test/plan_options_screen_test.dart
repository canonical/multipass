import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:pbt_studio_flutter/client/studio_client.dart';
import 'package:pbt_studio_flutter/main.dart';
import 'package:pbt_studio_flutter/src/rust/api.dart';

class _PlanOptionsMockClient implements StudioClient {
  final _events = StreamController<StudioEventDto>.broadcast();
  ModelConfigDto _config = const ModelConfigDto(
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

  int _rev = 1;
  bool _hasStep = false;
  bool _duplicated = false;
  int applyAllCalls = 0;

  static const _launchProbe = ActionSpecDto(
    family: 'launch',
    vm: 'pbt-vm1',
    destinationName: null,
    targetAll: false,
    targetNames: [],
    cpus: 1,
    memoryMib: 768,
    diskMib: 5120,
    force: false,
    runningOnly: false,
    snapshotName: null,
    comment: null,
    restart: false,
    destructive: false,
  );

  PlanSnapshotDto _buildSnapshot() {
    final steps = _hasStep
        ? const [
            PlanStepDto(
              index: 0,
              family: 'launch',
              cliCommand:
                  'multipass launch --name pbt-vm1 --cpus 1 --memory 768M --disk 5120M noble',
              predictedOutcome: 'Success',
              isLegal: true,
              illegalReason: null,
              predictionChangedFrom: null,
              action: _launchProbe,
              predictedVms: [LifecycleVmDto(name: 'pbt-vm1', state: 'Running')],
              predictedSnapshots: [],
            ),
          ]
        : const <PlanStepDto>[];

    final t0 = PlannedTestSummaryDto(
      id: BigInt.one,
      index: 0,
      name: 'Generated #1',
      source: 'Generated',
      stepCount: steps.length,
      isValid: true,
      firstInvalidStep: null,
      firstInvalidReason: null,
      changedPredictionCount: 0,
      generationSeed: _hasStep ? null : BigInt.from(2026),
      editedFromSeed: _hasStep ? BigInt.from(2026) : null,
    );

    final tests = <PlannedTestSummaryDto>[
      t0,
      if (_duplicated)
        PlannedTestSummaryDto(
          id: BigInt.two,
          index: 1,
          name: 'Generated #1 (copy)',
          source: 'Generated',
          stepCount: steps.length,
          isValid: true,
          firstInvalidStep: null,
          firstInvalidReason: null,
          changedPredictionCount: 0,
          generationSeed: null,
          editedFromSeed: BigInt.from(2026),
        ),
    ];

    return PlanSnapshotDto(
      planRevision: BigInt.from(_rev),
      tests: tests,
      selectedTestIndex: 0,
      selectedTest: PlannedTestDetailDto(
        summary: t0,
        config: _config,
        steps: steps,
        endVms: _hasStep
            ? const [LifecycleVmDto(name: 'pbt-vm1', state: 'Running')]
            : const [],
        endSnapshots: const [],
        legalNextSchemas: const [
          SchemaSuggestionDto(
            schemaIndex: 0,
            family: 'launch',
            scenarioClass: 'Valid',
            label: 'LaunchValid',
            cliCommand:
                'multipass launch --name pbt-vm1 --cpus 1 --memory 768M --disk 5120M noble',
            predictedOutcome: 'Success',
            probeAction: _launchProbe,
          ),
        ],
        knownVmNames: _hasStep ? const ['pbt-vm1'] : const [],
        knownSnapshots: const [],
      ),
      lastSuiteSummary: const SuiteSummaryDto(
        generatedCount: 2,
        totalSteps: 16,
        uniqueAtomsCovered: 12,
        targetAtoms: 24,
      ),
      defaultConfig: _config,
    );
  }

  @override
  Future<PlanSnapshotDto> getPlanSnapshot({int? selectedIndex}) async =>
      _buildSnapshot();

  @override
  Future<PlanSnapshotDto> addManualTest({String? name}) async {
    _rev++;
    return _buildSnapshot();
  }

  @override
  Future<PlanSnapshotDto> importTraceIntoPlan(String path) async =>
      _buildSnapshot();

  @override
  Future<PlanSnapshotDto> duplicatePlannedTest(int testIndex) async {
    _duplicated = true;
    _rev++;
    return _buildSnapshot();
  }

  @override
  Future<PlanSnapshotDto> removePlannedTest(int testIndex) async {
    _duplicated = false;
    _rev++;
    return _buildSnapshot();
  }

  @override
  Future<PlanSnapshotDto> generateSuiteIntoPlan({
    required BigInt baseSeed,
    required int count,
    required int stepsPerTest,
    required String strategy,
  }) async {
    _rev++;
    return _buildSnapshot();
  }

  @override
  Future<PlanSnapshotDto> appendRandomSchemaAction(
    int testIndex,
    int schemaIndex,
  ) async {
    _hasStep = true;
    _rev++;
    return _buildSnapshot();
  }

  @override
  Future<PlanSnapshotDto> appendConfiguredAction(
    int testIndex,
    ActionSpecDto action,
  ) async {
    _hasStep = true;
    _rev++;
    return _buildSnapshot();
  }

  @override
  Future<ActionPreviewDto> previewConfiguredAction(
    int testIndex,
    ActionSpecDto action,
  ) async => const ActionPreviewDto(
    cliCommand:
        'multipass launch --name pbt-vm1 --cpus 1 --memory 768M --disk 5120M noble',
    predictedOutcome: 'Success',
    isLegal: true,
    illegalReason: null,
  );

  @override
  Future<PlanSnapshotDto> movePlanStep(
    int testIndex,
    int stepIndex, {
    required bool up,
  }) async => _buildSnapshot();

  @override
  Future<PlanSnapshotDto> removePlanStep(int testIndex, int stepIndex) async {
    _hasStep = false;
    _rev++;
    return _buildSnapshot();
  }

  @override
  Future<void> savePlannedTest(int testIndex, String path) async {}

  @override
  Future<ModelConfigDto> getDefaultModelConfig() async => _config;

  @override
  Future<ModelConfigDto> setDefaultModelConfig(ModelConfigDto config) async {
    _config = config;
    return _config;
  }

  @override
  Future<ModelConfigDto> resetDefaultModelConfig() async => _config;

  @override
  Future<PlanSnapshotDto> applyModelConfigToTest(
    int testIndex,
    ModelConfigDto config,
  ) async {
    _config = config;
    return _buildSnapshot();
  }

  @override
  Future<PlanSnapshotDto> applyModelConfigToAllTests(
    ModelConfigDto config,
  ) async {
    applyAllCalls++;
    _config = config;
    return _buildSnapshot();
  }

  @override
  List<String> listSimulatorFaults() => const [];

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
  Future<JobTerminalDto?> getJobResult(BigInt jobId) async => null;

  @override
  Stream<StudioEventDto> subscribeEvents() => _events.stream;

  @override
  Future<BigInt> startSimulatorExecute({
    required String mode,
    required int repeatCount,
    required String onFailure,
    required FaultSelectionDto faultSelection,
    int pacingDelayMs = 0,
  }) async => BigInt.from(3);

  @override
  Future<LiveConfirmDto> prepareLiveExecute({
    required String binaryPath,
    required String mode,
    required int repeatCount,
    required String onFailure,
    required String cleanupPolicy,
  }) async => LiveConfirmDto(
    confirmationId: 'live-1',
    binaryPath: binaryPath,
    operationSummary: 'op',
    budgetSummary: 'budget',
    warning: 'This operation deletes all Multipass instances.',
    planRevision: BigInt.one,
  );

  @override
  Future<BigInt> confirmLiveExecute(String confirmationId) async =>
      BigInt.from(4);

  @override
  Future<bool> cancelLiveExecute(String confirmationId) async => true;

  @override
  Future<HistorySnapshotDto> getHistory() async => const HistorySnapshotDto(
    totalRuns: 0,
    passedRuns: 0,
    failedRuns: 0,
    infraErrorRuns: 0,
    cancelledRuns: 0,
    recentRuns: [],
    retainedFailures: [],
  );

  @override
  Future<JobProgressDto?> getLiveProgress() async => null;

  @override
  Future<void> shutdown() async {
    await _events.close();
  }
}

void main() {
  testWidgets(
    'Plan & Options screens support grouped +Add, clickable step preview, provenance, and ModelConfig at 1.0x and 1.3x',
    (tester) async {
      tester.view.physicalSize = const Size(1440, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      for (final scale in [1.0, 1.3]) {
        final client = _PlanOptionsMockClient();
        await tester.pumpWidget(
          MediaQuery(
            data: MediaQueryData(textScaler: TextScaler.linear(scale)),
            child: PbtStudioApp(key: ValueKey(scale), client: client),
          ),
        );
        await tester.pumpAndSettle();

        // Switch to Plan tab.
        await tester.tap(find.text('Plan'));
        await tester.pumpAndSettle();

        expect(find.text('Test Plan Queue (1)'), findsOneWidget);
        expect(find.text('launch (1)'), findsOneWidget);
        expect(find.text('Seed: 2026'), findsOneWidget);

        // Click "+ Add" under grouped launch schema -> appends step, shows step state preview & edited provenance.
        await tester.tap(find.text('+ Add'));
        await tester.pumpAndSettle();

        expect(find.text('Predicted State After Step #00'), findsOneWidget);
        expect(find.text('Edited (from seed 2026)'), findsOneWidget);
        expect(find.text('pbt-vm1'), findsOneWidget);

        // Open Configure dialog and verify Live Prediction Preview.
        await tester.tap(find.text('Configure'));
        await tester.pumpAndSettle();
        expect(find.text('Configure launch action'), findsOneWidget);
        expect(find.text('Live Prediction Preview'), findsOneWidget);
        await tester.tap(find.text('Cancel'));
        await tester.pumpAndSettle();

        // Duplicate test -> 2 tests in queue.
        await tester.tap(find.byTooltip('Duplicate test').first);
        await tester.pumpAndSettle();
        expect(find.text('Test Plan Queue (2)'), findsOneWidget);

        // Switch to Options tab and apply ModelConfig to all tests.
        await tester.tap(find.text('Options'));
        await tester.pumpAndSettle();
        expect(find.text('ModelConfig Options'), findsOneWidget);
        expect(find.text('Valid ModelConfig'), findsOneWidget);

        await tester.tap(find.text('Apply to All Planned Tests'));
        await tester.pumpAndSettle();
        expect(client.applyAllCalls, 1);
      }
    },
  );
}
