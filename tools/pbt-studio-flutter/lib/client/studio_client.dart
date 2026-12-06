import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';

import '../src/rust/api.dart';
import '../src/rust/api.dart' as rust_api;
import '../src/rust/frb_generated.dart';

/// Abstract Studio client so widget tests use a fast `MockStudioClient` while the
/// packaged app and FFI integration tests use `FfiStudioClient`.
abstract class StudioClient {
  List<String> listSimulatorFaults();
  Future<ArtifactSummaryDto> openTrace(String path);
  Future<ArtifactSummaryDto> loadSampleRestoreStaleHead();
  Future<ArtifactSummaryDto> generateSeededTrace(BigInt seed, int steps);
  Future<ArtifactSummaryDto> getArtifactSummary(String artifactId);
  Future<StepDetailDto> getStepDetail(String artifactId, int stepIndex);
  Future<void> saveArtifact(String artifactId, String path);
  Future<BigInt> startReplay(
    String artifactId,
    FaultSelectionDto faultSelection, {
    int pacingDelayMs = 0,
  });
  Future<BigInt> startShrink(
    String artifactId,
    FaultSelectionDto faultSelection, {
    int maxReplays = 200,
  });
  Future<bool> pauseJob(BigInt jobId);
  Future<bool> resumeJob(BigInt jobId);
  Future<bool> stopJob(BigInt jobId);
  Future<JobTerminalDto?> getJobResult(BigInt jobId);
  Stream<StudioEventDto> subscribeEvents();
  Future<PlanSnapshotDto> getPlanSnapshot({int? selectedIndex});
  Future<PlanSnapshotDto> addManualTest({String? name});
  Future<PlanSnapshotDto> importTraceIntoPlan(String path);
  Future<PlanSnapshotDto> duplicatePlannedTest(int testIndex);
  Future<PlanSnapshotDto> removePlannedTest(int testIndex);
  Future<PlanSnapshotDto> generateSuiteIntoPlan({
    required BigInt baseSeed,
    required int count,
    required int stepsPerTest,
    required String strategy,
  });
  Future<PlanSnapshotDto> appendRandomSchemaAction(
    int testIndex,
    int schemaIndex,
  );
  Future<PlanSnapshotDto> appendConfiguredAction(
    int testIndex,
    ActionSpecDto action,
  );
  Future<ActionPreviewDto> previewConfiguredAction(
    int testIndex,
    ActionSpecDto action,
  );
  Future<PlanSnapshotDto> movePlanStep(
    int testIndex,
    int stepIndex, {
    required bool up,
  });
  Future<PlanSnapshotDto> removePlanStep(int testIndex, int stepIndex);
  Future<void> savePlannedTest(int testIndex, String path);
  Future<ModelConfigDto> getDefaultModelConfig();
  Future<ModelConfigDto> setDefaultModelConfig(ModelConfigDto config);
  Future<ModelConfigDto> resetDefaultModelConfig();
  Future<PlanSnapshotDto> applyModelConfigToTest(
    int testIndex,
    ModelConfigDto config,
  );
  Future<PlanSnapshotDto> applyModelConfigToAllTests(ModelConfigDto config);
  Future<BigInt> startSimulatorExecute({
    required String mode,
    required int repeatCount,
    required String onFailure,
    required FaultSelectionDto faultSelection,
    int pacingDelayMs = 0,
  });
  Future<LiveConfirmDto> prepareLiveExecute({
    required String binaryPath,
    required String mode,
    required int repeatCount,
    required String onFailure,
    required String cleanupPolicy,
  });
  Future<BigInt> confirmLiveExecute(String confirmationId);
  Future<bool> cancelLiveExecute(String confirmationId);
  Future<HistorySnapshotDto> getHistory();
  Future<JobProgressDto?> getLiveProgress();
  Future<void> shutdown();
}

/// Resolves the bundled `libmultipass_pbt_studio_ffi.so` strictly relative to the
/// running executable (`<exe_dir>/lib/libmultipass_pbt_studio_ffi.so`) with no
/// `LD_LIBRARY_PATH` or repository-relative fallback.
String resolveBundledFfiLibraryPath() {
  final exeDir = File(Platform.resolvedExecutable).parent.path;
  return '$exeDir${Platform.pathSeparator}lib${Platform.pathSeparator}libmultipass_pbt_studio_ffi.so';
}

class FfiStudioClient implements StudioClient {
  FfiStudioClient._(this._session);

  static bool _initialized = false;
  final StudioSession _session;

  static Future<FfiStudioClient> create({String? libraryPathOverride}) async {
    if (!_initialized) {
      final path = libraryPathOverride ?? resolveBundledFfiLibraryPath();
      await RustLib.init(externalLibrary: ExternalLibrary.open(path));
      _initialized = true;
    }
    final session = StudioSession();
    return FfiStudioClient._(session);
  }

  @override
  List<String> listSimulatorFaults() => rust_api.listSimulatorFaults();

  @override
  Future<ArtifactSummaryDto> openTrace(String path) =>
      _session.openTrace(path: path);

  @override
  Future<ArtifactSummaryDto> loadSampleRestoreStaleHead() =>
      _session.loadSampleRestoreStaleHead();

  @override
  Future<ArtifactSummaryDto> generateSeededTrace(BigInt seed, int steps) =>
      _session.generateSeededTrace(seed: seed, steps: steps);

  @override
  Future<ArtifactSummaryDto> getArtifactSummary(String artifactId) =>
      _session.getArtifactSummary(artifactId: artifactId);

  @override
  Future<StepDetailDto> getStepDetail(String artifactId, int stepIndex) =>
      _session.getStepDetail(artifactId: artifactId, stepIndex: stepIndex);

  @override
  Future<void> saveArtifact(String artifactId, String path) =>
      _session.saveArtifact(artifactId: artifactId, path: path);

  @override
  Future<BigInt> startReplay(
    String artifactId,
    FaultSelectionDto faultSelection, {
    int pacingDelayMs = 0,
  }) => _session.startReplay(
    artifactId: artifactId,
    faultSelection: faultSelection,
    pacingDelayMs: BigInt.from(pacingDelayMs),
  );

  @override
  Future<BigInt> startShrink(
    String artifactId,
    FaultSelectionDto faultSelection, {
    int maxReplays = 200,
  }) => _session.startShrink(
    artifactId: artifactId,
    faultSelection: faultSelection,
    maxReplays: maxReplays,
  );

  @override
  Future<bool> pauseJob(BigInt jobId) => _session.pauseJob(jobId: jobId);

  @override
  Future<bool> resumeJob(BigInt jobId) => _session.resumeJob(jobId: jobId);

  @override
  Future<bool> stopJob(BigInt jobId) => _session.stopJob(jobId: jobId);

  @override
  Future<JobTerminalDto?> getJobResult(BigInt jobId) =>
      _session.getJobResult(jobId: jobId);

  @override
  Stream<StudioEventDto> subscribeEvents() => _session.subscribeEvents();

  @override
  Future<PlanSnapshotDto> getPlanSnapshot({int? selectedIndex}) =>
      _session.getPlanSnapshot(selectedIndex: selectedIndex);

  @override
  Future<PlanSnapshotDto> addManualTest({String? name}) =>
      _session.addManualTest(name: name);

  @override
  Future<PlanSnapshotDto> importTraceIntoPlan(String path) =>
      _session.importTraceIntoPlan(path: path);

  @override
  Future<PlanSnapshotDto> duplicatePlannedTest(int testIndex) =>
      _session.duplicatePlannedTest(testIndex: testIndex);

  @override
  Future<PlanSnapshotDto> removePlannedTest(int testIndex) =>
      _session.removePlannedTest(testIndex: testIndex);

  @override
  Future<PlanSnapshotDto> generateSuiteIntoPlan({
    required BigInt baseSeed,
    required int count,
    required int stepsPerTest,
    required String strategy,
  }) => _session.generateSuiteIntoPlan(
    baseSeed: baseSeed,
    count: count,
    stepsPerTest: stepsPerTest,
    strategy: strategy,
  );

  @override
  Future<PlanSnapshotDto> appendRandomSchemaAction(
    int testIndex,
    int schemaIndex,
  ) => _session.appendRandomSchemaAction(
    testIndex: testIndex,
    schemaIndex: schemaIndex,
  );

  @override
  Future<PlanSnapshotDto> appendConfiguredAction(
    int testIndex,
    ActionSpecDto action,
  ) => _session.appendConfiguredAction(testIndex: testIndex, action: action);

  @override
  Future<ActionPreviewDto> previewConfiguredAction(
    int testIndex,
    ActionSpecDto action,
  ) => _session.previewConfiguredAction(testIndex: testIndex, action: action);

  @override
  Future<PlanSnapshotDto> movePlanStep(
    int testIndex,
    int stepIndex, {
    required bool up,
  }) =>
      _session.movePlanStep(testIndex: testIndex, stepIndex: stepIndex, up: up);

  @override
  Future<PlanSnapshotDto> removePlanStep(int testIndex, int stepIndex) =>
      _session.removePlanStep(testIndex: testIndex, stepIndex: stepIndex);

  @override
  Future<void> savePlannedTest(int testIndex, String path) =>
      _session.savePlannedTest(testIndex: testIndex, path: path);

  @override
  Future<ModelConfigDto> getDefaultModelConfig() =>
      _session.getDefaultModelConfig();

  @override
  Future<ModelConfigDto> setDefaultModelConfig(ModelConfigDto config) =>
      _session.setDefaultModelConfig(config: config);

  @override
  Future<ModelConfigDto> resetDefaultModelConfig() =>
      _session.resetDefaultModelConfig();

  @override
  Future<PlanSnapshotDto> applyModelConfigToTest(
    int testIndex,
    ModelConfigDto config,
  ) => _session.applyModelConfigToTest(testIndex: testIndex, config: config);

  @override
  Future<PlanSnapshotDto> applyModelConfigToAllTests(ModelConfigDto config) =>
      _session.applyModelConfigToAllTests(config: config);

  @override
  Future<BigInt> startSimulatorExecute({
    required String mode,
    required int repeatCount,
    required String onFailure,
    required FaultSelectionDto faultSelection,
    int pacingDelayMs = 0,
  }) => _session.startSimulatorExecute(
    mode: mode,
    repeatCount: repeatCount,
    onFailure: onFailure,
    faultSelection: faultSelection,
    pacingDelayMs: BigInt.from(pacingDelayMs),
  );

  @override
  Future<LiveConfirmDto> prepareLiveExecute({
    required String binaryPath,
    required String mode,
    required int repeatCount,
    required String onFailure,
    required String cleanupPolicy,
  }) => _session.prepareLiveExecute(
    binaryPath: binaryPath,
    mode: mode,
    repeatCount: repeatCount,
    onFailure: onFailure,
    cleanupPolicy: cleanupPolicy,
  );

  @override
  Future<BigInt> confirmLiveExecute(String confirmationId) =>
      _session.confirmLiveExecute(confirmationId: confirmationId);

  @override
  Future<bool> cancelLiveExecute(String confirmationId) =>
      _session.cancelLiveExecute(confirmationId: confirmationId);

  @override
  Future<HistorySnapshotDto> getHistory() => _session.getHistory();

  @override
  Future<JobProgressDto?> getLiveProgress() => _session.getLiveProgress();

  @override
  Future<void> shutdown() => _session.shutdown();
}
