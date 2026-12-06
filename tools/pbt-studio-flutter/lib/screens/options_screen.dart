import 'package:flutter/material.dart';

import '../client/studio_client.dart';
import '../src/rust/api.dart';
import '../theme.dart';

class OptionsScreen extends StatefulWidget {
  const OptionsScreen({
    super.key,
    required this.client,
    this.selectedPlanTestIndex,
    this.onPlanConfigApplied,
  });

  final StudioClient client;
  final int? selectedPlanTestIndex;
  final VoidCallback? onPlanConfigApplied;

  @override
  State<OptionsScreen> createState() => _OptionsScreenState();
}

class _OptionsScreenState extends State<OptionsScreen> {
  final _pinnedImageCtrl = TextEditingController();
  final _maxInstancesCtrl = TextEditingController();
  final _maxRunningCtrl = TextEditingController();
  final _minCpusCtrl = TextEditingController();
  final _maxCpusCtrl = TextEditingController();
  final _minMemCtrl = TextEditingController();
  final _maxMemCtrl = TextEditingController();
  final _minDiskCtrl = TextEditingController();
  final _maxDiskCtrl = TextEditingController();
  final _stepMibCtrl = TextEditingController();
  final _maxSnapsCtrl = TextEditingController();

  bool _enableMultiTarget = true;
  bool _supportsSuspend = true;
  bool _supportsSnapshots = true;
  bool _includeIdempotent = true;
  bool _includeNegative = true;

  ModelConfigDto? _config;
  String? _statusMessage;
  String? _errorMessage;
  bool _loading = true;

  @override
  void initState() {
    super.initState();
    _loadConfig();
  }

  @override
  void dispose() {
    _pinnedImageCtrl.dispose();
    _maxInstancesCtrl.dispose();
    _maxRunningCtrl.dispose();
    _minCpusCtrl.dispose();
    _maxCpusCtrl.dispose();
    _minMemCtrl.dispose();
    _maxMemCtrl.dispose();
    _minDiskCtrl.dispose();
    _maxDiskCtrl.dispose();
    _stepMibCtrl.dispose();
    _maxSnapsCtrl.dispose();
    super.dispose();
  }

  Future<void> _loadConfig() async {
    try {
      final cfg = await widget.client.getDefaultModelConfig();
      if (!mounted) return;
      _populateFromDto(cfg);
      setState(() => _loading = false);
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _errorMessage = e.toString();
        _loading = false;
      });
    }
  }

  void _populateFromDto(ModelConfigDto cfg) {
    _config = cfg;
    _pinnedImageCtrl.text = cfg.pinnedImage;
    _maxInstancesCtrl.text = cfg.maxInstances.toString();
    _maxRunningCtrl.text = cfg.maxRunningInstances.toString();
    _minCpusCtrl.text = cfg.minCpus.toString();
    _maxCpusCtrl.text = cfg.maxCpus.toString();
    _minMemCtrl.text = cfg.minMemoryMib.toString();
    _maxMemCtrl.text = cfg.maxMemoryMib.toString();
    _minDiskCtrl.text = cfg.minDiskMib.toString();
    _maxDiskCtrl.text = cfg.maxDiskMib.toString();
    _stepMibCtrl.text = cfg.resourceStepMib.toString();
    _maxSnapsCtrl.text = cfg.maxSnapshotsPerVm.toString();
    _enableMultiTarget = cfg.enableMultiTarget;
    _supportsSuspend = cfg.supportsSuspend;
    _supportsSnapshots = cfg.supportsSnapshots;
    _includeIdempotent = cfg.includeIdempotent;
    _includeNegative = cfg.includeNegative;
  }

  ModelConfigDto _buildDraftDto() {
    int parseInt(TextEditingController ctrl, int fallback) =>
        int.tryParse(ctrl.text.trim()) ?? fallback;
    final base = _config!;
    return ModelConfigDto(
      pinnedImage: _pinnedImageCtrl.text.trim(),
      maxInstances: parseInt(_maxInstancesCtrl, base.maxInstances),
      maxRunningInstances: parseInt(_maxRunningCtrl, base.maxRunningInstances),
      minCpus: parseInt(_minCpusCtrl, base.minCpus),
      maxCpus: parseInt(_maxCpusCtrl, base.maxCpus),
      minMemoryMib: parseInt(_minMemCtrl, base.minMemoryMib),
      maxMemoryMib: parseInt(_maxMemCtrl, base.maxMemoryMib),
      minDiskMib: parseInt(_minDiskCtrl, base.minDiskMib),
      maxDiskMib: parseInt(_maxDiskCtrl, base.maxDiskMib),
      resourceStepMib: parseInt(_stepMibCtrl, base.resourceStepMib),
      maxSnapshotsPerVm: parseInt(_maxSnapsCtrl, base.maxSnapshotsPerVm),
      enableMultiTarget: _enableMultiTarget,
      supportsSuspend: _supportsSuspend,
      supportsSnapshots: _supportsSnapshots,
      includeIdempotent: _includeIdempotent,
      includeNegative: _includeNegative,
      validationError: null,
    );
  }

  Future<void> _saveDefault() async {
    try {
      final updated = await widget.client.setDefaultModelConfig(
        _buildDraftDto(),
      );
      if (!mounted) return;
      setState(() {
        _config = updated;
        _errorMessage = updated.validationError;
        _statusMessage = updated.validationError == null
            ? 'Saved default ModelConfig for new tests and generated suites.'
            : null;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _errorMessage = e.toString();
        _statusMessage = null;
      });
    }
  }

  Future<void> _applyToSelectedTest() async {
    final idx = widget.selectedPlanTestIndex;
    if (idx == null) return;
    try {
      final snap = await widget.client.applyModelConfigToTest(
        idx,
        _buildDraftDto(),
      );
      if (!mounted) return;
      setState(() {
        _config = snap.defaultConfig;
        _errorMessage = null;
        _statusMessage = 'Applied ModelConfig to selected test #${idx + 1}.';
      });
      widget.onPlanConfigApplied?.call();
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _errorMessage = e.toString();
        _statusMessage = null;
      });
    }
  }

  Future<void> _applyToAllTests() async {
    try {
      final snap = await widget.client.applyModelConfigToAllTests(
        _buildDraftDto(),
      );
      if (!mounted) return;
      setState(() {
        _config = snap.defaultConfig;
        _errorMessage = null;
        _statusMessage =
            'Applied ModelConfig to all ${snap.tests.length} planned test(s).';
      });
      widget.onPlanConfigApplied?.call();
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _errorMessage = e.toString();
        _statusMessage = null;
      });
    }
  }

  Future<void> _resetDefaults() async {
    try {
      final reset = await widget.client.resetDefaultModelConfig();
      if (!mounted) return;
      setState(() {
        _populateFromDto(reset);
        _errorMessage = null;
        _statusMessage = 'ModelConfig reset to defaults.';
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _errorMessage = e.toString();
        _statusMessage = null;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    if (_loading) {
      return const Center(child: CircularProgressIndicator());
    }
    if (_config == null) {
      return Center(
        child: Text(_errorMessage ?? 'Unable to load ModelConfig.'),
      );
    }

    final validationErr = _config!.validationError ?? _errorMessage;
    final isValid = validationErr == null;

    return SingleChildScrollView(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Container(
            padding: const EdgeInsets.all(14),
            decoration: BoxDecoration(
              color: Colors.white,
              border: Border.all(color: MultipassColors.borderSubtle),
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Wrap(
                  spacing: 10,
                  runSpacing: 6,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    const Text(
                      'ModelConfig Options',
                      style: TextStyle(
                        fontSize: 16,
                        fontWeight: FontWeight.bold,
                      ),
                    ),
                    Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 8,
                        vertical: 3,
                      ),
                      decoration: BoxDecoration(
                        color:
                            (isValid
                                    ? MultipassColors.primaryGreen
                                    : MultipassColors.dangerRed)
                                .withAlpha(24),
                        border: Border.all(
                          color: isValid
                              ? MultipassColors.primaryGreen
                              : MultipassColors.dangerRed,
                        ),
                      ),
                      child: Text(
                        isValid
                            ? 'Valid ModelConfig'
                            : 'Invalid: $validationErr',
                        style: TextStyle(
                          fontSize: 12,
                          fontWeight: FontWeight.bold,
                          color: isValid
                              ? MultipassColors.primaryGreen
                              : MultipassColors.dangerRed,
                        ),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 6),
                const Text(
                  'New manual tests and generated suites use this ModelConfig automatically. You can also apply it to existing planned tests below.',
                  style: TextStyle(
                    fontSize: 12.5,
                    color: MultipassColors.textSecondary,
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(height: 12),
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(child: _buildResourcesCard()),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    _buildCapabilitiesCard(),
                    const SizedBox(height: 12),
                    _buildActionsCard(),
                  ],
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _buildResourcesCard() {
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: Colors.white,
        border: Border.all(color: MultipassColors.borderSubtle),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Text(
            'Instances & Resource Bounds',
            style: TextStyle(fontSize: 14, fontWeight: FontWeight.bold),
          ),
          const SizedBox(height: 12),
          _field('Pinned image', _pinnedImageCtrl),
          const SizedBox(height: 8),
          Row(
            children: [
              Expanded(child: _field('Max total instances', _maxInstancesCtrl)),
              const SizedBox(width: 8),
              Expanded(child: _field('Max running instances', _maxRunningCtrl)),
            ],
          ),
          const SizedBox(height: 8),
          Row(
            children: [
              Expanded(child: _field('Min CPUs', _minCpusCtrl)),
              const SizedBox(width: 8),
              Expanded(child: _field('Max CPUs', _maxCpusCtrl)),
            ],
          ),
          const SizedBox(height: 8),
          Row(
            children: [
              Expanded(child: _field('Min memory (MiB)', _minMemCtrl)),
              const SizedBox(width: 8),
              Expanded(child: _field('Max memory (MiB)', _maxMemCtrl)),
            ],
          ),
          const SizedBox(height: 8),
          Row(
            children: [
              Expanded(child: _field('Min disk (MiB)', _minDiskCtrl)),
              const SizedBox(width: 8),
              Expanded(child: _field('Max disk (MiB)', _maxDiskCtrl)),
            ],
          ),
          const SizedBox(height: 8),
          Row(
            children: [
              Expanded(child: _field('Resource step (MiB)', _stepMibCtrl)),
              const SizedBox(width: 8),
              Expanded(child: _field('Max snapshots per VM', _maxSnapsCtrl)),
            ],
          ),
        ],
      ),
    );
  }

  Widget _buildCapabilitiesCard() {
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        border: Border.all(color: MultipassColors.borderSubtle),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Text(
            'Capabilities & Scenario Classes',
            style: TextStyle(fontSize: 14, fontWeight: FontWeight.bold),
          ),
          const SizedBox(height: 8),
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            dense: true,
            title: const Text('Enable multi-target batches & --all'),
            value: _enableMultiTarget,
            onChanged: (v) => setState(() => _enableMultiTarget = v ?? true),
          ),
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            dense: true,
            title: const Text('Backend supports suspend'),
            value: _supportsSuspend,
            onChanged: (v) => setState(() => _supportsSuspend = v ?? true),
          ),
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            dense: true,
            title: const Text('Backend supports snapshots / restore'),
            value: _supportsSnapshots,
            onChanged: (v) => setState(() => _supportsSnapshots = v ?? true),
          ),
          const Divider(height: 16),
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            dense: true,
            title: const Text('Include Idempotent (no-op) schemas'),
            value: _includeIdempotent,
            onChanged: (v) => setState(() => _includeIdempotent = v ?? true),
          ),
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            dense: true,
            title: const Text('Include Negative (expected-rejection) schemas'),
            value: _includeNegative,
            onChanged: (v) => setState(() => _includeNegative = v ?? true),
          ),
        ],
      ),
    );
  }

  Widget _buildActionsCard() {
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: Colors.white,
        border: Border.all(color: MultipassColors.borderSubtle),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Text(
            'Apply & Reset',
            style: TextStyle(fontSize: 14, fontWeight: FontWeight.bold),
          ),
          const SizedBox(height: 10),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              TextButton(
                onPressed: _saveDefault,
                child: const Text('Save as Default'),
              ),
              OutlinedButton(
                onPressed: widget.selectedPlanTestIndex != null
                    ? _applyToSelectedTest
                    : null,
                child: const Text('Apply to Selected Test'),
              ),
              OutlinedButton(
                onPressed: _applyToAllTests,
                child: const Text('Apply to All Planned Tests'),
              ),
              OutlinedButton(
                onPressed: _resetDefaults,
                child: const Text('Reset to Defaults'),
              ),
            ],
          ),
          if (_statusMessage != null) ...[
            const SizedBox(height: 10),
            Text(
              _statusMessage!,
              style: const TextStyle(
                color: MultipassColors.primaryGreen,
                fontSize: 12.5,
                fontWeight: FontWeight.w500,
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _field(String label, TextEditingController controller) {
    return TextField(
      controller: controller,
      decoration: InputDecoration(
        labelText: label,
        border: const OutlineInputBorder(),
        isDense: true,
      ),
    );
  }
}
