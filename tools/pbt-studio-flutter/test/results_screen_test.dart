import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:pbt_studio_flutter/client/studio_client.dart';
import 'package:pbt_studio_flutter/main.dart';
import 'package:pbt_studio_flutter/src/rust/api.dart';

class _MockStudioClient implements StudioClient {
  _MockStudioClient({required this.sampleDoc, required this.step5Detail});

  final ArtifactSummaryDto sampleDoc;
  final StepDetailDto step5Detail;
  final _events = StreamController<StudioEventDto>.broadcast();

  @override
  List<String> listSimulatorFaults() => const ['restore-stale-head'];

  @override
  Future<ArtifactSummaryDto> loadSampleRestoreStaleHead() async => sampleDoc;

  @override
  Future<StepDetailDto> getStepDetail(String artifactId, int stepIndex) async =>
      step5Detail;

  @override
  Future<ArtifactSummaryDto> openTrace(String path) async => sampleDoc;

  @override
  Future<ArtifactSummaryDto> generateSeededTrace(
    BigInt seed,
    int steps,
  ) async => sampleDoc;

  @override
  Future<ArtifactSummaryDto> getArtifactSummary(String artifactId) async =>
      sampleDoc;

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

  static PlanSnapshotDto get _emptyPlan => PlanSnapshotDto(
    planRevision: BigInt.one,
    tests: const [],
    selectedTestIndex: null,
    selectedTest: null,
    lastSuiteSummary: null,
    defaultConfig: _defaultConfig,
  );

  @override
  Future<PlanSnapshotDto> getPlanSnapshot({int? selectedIndex}) async =>
      _emptyPlan;

  @override
  Future<PlanSnapshotDto> addManualTest({String? name}) async => _emptyPlan;

  @override
  Future<PlanSnapshotDto> importTraceIntoPlan(String path) async => _emptyPlan;

  @override
  Future<PlanSnapshotDto> duplicatePlannedTest(int testIndex) async =>
      _emptyPlan;

  @override
  Future<PlanSnapshotDto> removePlannedTest(int testIndex) async => _emptyPlan;

  @override
  Future<PlanSnapshotDto> generateSuiteIntoPlan({
    required BigInt baseSeed,
    required int count,
    required int stepsPerTest,
    required String strategy,
  }) async => _emptyPlan;

  @override
  Future<PlanSnapshotDto> appendRandomSchemaAction(
    int testIndex,
    int schemaIndex,
  ) async => _emptyPlan;

  @override
  Future<PlanSnapshotDto> appendConfiguredAction(
    int testIndex,
    ActionSpecDto action,
  ) async => _emptyPlan;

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
  }) async => _emptyPlan;

  @override
  Future<PlanSnapshotDto> removePlanStep(int testIndex, int stepIndex) async =>
      _emptyPlan;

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
  ) async => _emptyPlan;

  @override
  Future<PlanSnapshotDto> applyModelConfigToAllTests(
    ModelConfigDto config,
  ) async => _emptyPlan;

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
    'ResultsScreen displays restore-stale-head parent diagnosis at 1.0x and 1.3x text scale',
    (tester) async {
      final sample = ArtifactSummaryDto(
        artifactId: 'art-1',
        label: 'Sample: restore-stale-head',
        status: 'Failed',
        actionCount: 7,
        executedCount: 6,
        totalDurationMs: BigInt.from(42),
        failingStep: 5,
        defaultSelectedStep: 5,
        recordedFault: 'restore-stale-head',
        failureSignature: 'ModelDivergence',
        setupError: null,
        shrinkEligible: true,
        shrinkDisabledReason: null,
        generationSeed: null,
        steps: const [
          StepSummaryDto(
            index: 5,
            cliCommand: 'multipass snapshot vm1 --name s3',
            verdict: 'FAIL',
            commandOutcome: 'Succeeded',
            commandTime: '12 ms',
            totalStepTime: 'not recorded',
          ),
        ],
        timingRows: const [],
      );

      final step5 = StepDetailDto(
        index: 5,
        cliCommand: 'multipass snapshot vm1 --name s3',
        verdict: 'FAIL',
        commandOutcome: 'Succeeded',
        expectedOutcome: 'Success',
        commandTime: '12 ms',
        totalStepTime: 'not recorded',
        failureSignature: 'ModelDivergence',
        adapterError: null,
        explanations: const [
          MismatchExplanationDto(
            kind: 'SnapshotMetadata',
            headline:
                'Snapshot `s3` on `vm1`: expected parent `s1`, observed `s2`.',
            inferredCause:
                'Inferred cause: active snapshot head stayed on `s2`.',
            sources: ['snapshots[vm1.s3].parent'],
            expectedRaw: '"s1"',
            observedRaw: '"s2"',
          ),
        ],
        expectedVms: const [LifecycleVmDto(name: 'vm1', state: 'Stopped')],
        hasObservation: true,
        noObservationReason: null,
        observedVms: const [LifecycleVmDto(name: 'vm1', state: 'Stopped')],
        expectedSnapshots: const [
          SnapshotNodeDto(
            vmName: 'vm1',
            name: 's1',
            parent: null,
            isModelHead: false,
            isMismatched: false,
          ),
          SnapshotNodeDto(
            vmName: 'vm1',
            name: 's3',
            parent: 's1',
            isModelHead: true,
            isMismatched: true,
          ),
        ],
        observedSnapshots: const [
          SnapshotNodeDto(
            vmName: 'vm1',
            name: 's1',
            parent: null,
            isModelHead: false,
            isMismatched: false,
          ),
          SnapshotNodeDto(
            vmName: 'vm1',
            name: 's2',
            parent: 's1',
            isModelHead: false,
            isMismatched: false,
          ),
          SnapshotNodeDto(
            vmName: 'vm1',
            name: 's3',
            parent: 's2',
            isModelHead: false,
            isMismatched: true,
          ),
        ],
        receipt: ReceiptDto(
          exitCode: 0,
          durationMs: BigInt.from(12),
          stdout: '',
          stderr: '',
        ),
        stabilizationPolls: const [],
      );

      final client = _MockStudioClient(sampleDoc: sample, step5Detail: step5);
      tester.view.physicalSize = const Size(1440, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      for (final scale in [1.0, 1.3]) {
        await tester.pumpWidget(
          MediaQuery(
            data: MediaQueryData(textScaler: TextScaler.linear(scale)),
            child: PbtStudioApp(key: ValueKey(scale), client: client),
          ),
        );
        await tester.pumpAndSettle();
        await tester.tap(find.text('Results'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Load Sample: restore-stale-head').first);
        await tester.pumpAndSettle();

        expect(
          find.text(
            'Snapshot `s3` on `vm1`: expected parent `s1`, observed `s2`.',
          ),
          findsOneWidget,
        );
        expect(find.text('Verdict: FAIL'), findsOneWidget);
        expect(find.text('Command: Succeeded'), findsOneWidget);
        expect(find.text('Total step time: not recorded'), findsOneWidget);
      }
    },
  );

  testWidgets(
    'Zero-step setup_error shows banner and disables Shrink Failure',
    (tester) async {
      final setupDoc = ArtifactSummaryDto(
        artifactId: 'art-setup',
        label: 'preflight-unreachable',
        status: 'InfrastructureError',
        actionCount: 2,
        executedCount: 0,
        totalDurationMs: BigInt.from(5),
        failingStep: null,
        defaultSelectedStep: 0,
        recordedFault: null,
        failureSignature: 'AdapterInfrastructure',
        setupError: '[Preflight] DaemonUnreachable: socket closed',
        shrinkEligible: false,
        shrinkDisabledReason:
            'Shrinking disabled: 0-step setup failure in phase `Preflight`.',
        generationSeed: null,
        steps: const [
          StepSummaryDto(
            index: 0,
            cliCommand: 'multipass stop vm1',
            verdict: 'NOT EXECUTED',
            commandOutcome: 'Not executed',
            commandTime: 'not recorded',
            totalStepTime: 'not recorded',
          ),
        ],
        timingRows: const [],
      );
      const step0 = StepDetailDto(
        index: 0,
        cliCommand: 'multipass stop vm1',
        verdict: 'NOT EXECUTED',
        commandOutcome: 'Not executed',
        expectedOutcome: 'Rejected(MissingInstance)',
        commandTime: 'not recorded',
        totalStepTime: 'not recorded',
        failureSignature: null,
        adapterError: null,
        explanations: [],
        expectedVms: [],
        hasObservation: false,
        noObservationReason: 'Step not executed — stopped due to setup error',
        observedVms: [],
        expectedSnapshots: [],
        observedSnapshots: [],
        receipt: null,
        stabilizationPolls: [],
      );

      final client = _MockStudioClient(sampleDoc: setupDoc, step5Detail: step0);
      tester.view.physicalSize = const Size(1440, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      await tester.pumpWidget(PbtStudioApp(client: client));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Results'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Load Sample: restore-stale-head').first);
      await tester.pumpAndSettle();

      expect(find.text('Setup Failure (0 executed steps)'), findsOneWidget);
      expect(
        find.text('[Preflight] DaemonUnreachable: socket closed'),
        findsOneWidget,
      );
      expect(find.text('No observation recorded'), findsOneWidget);

      final shrinkBtn = tester.widget<OutlinedButton>(
        find.widgetWithText(OutlinedButton, 'Shrink Failure'),
      );
      expect(shrinkBtn.onPressed, isNull);
    },
  );
}
