import 'package:built_collection/built_collection.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:multipass_gui/providers.dart';
import 'package:multipass_gui/vm_table/search_box.dart';
import 'package:multipass_gui/vm_table/vms.dart';

class _FakeAllVmInfosNotifier extends AllVmInfosNotifier {
  _FakeAllVmInfosNotifier(this._initial);
  final List<DetailedInfoItem> _initial;

  @override
  List<DetailedInfoItem> build() => _initial;
}

DetailedInfoItem _vm(String name, {Status status = Status.RUNNING}) =>
    DetailedInfoItem(
      name: name,
      instanceStatus: InstanceStatus(status: status),
    );

void main() {
  group('SelectedVmsNotifier', () {
    ProviderContainer buildContainer() {
      final container = ProviderContainer(
        overrides: [
          allVmInfosProvider.overrideWith(
            () => _FakeAllVmInfosNotifier([_vm('vm1'), _vm('vm2')]),
          ),
        ],
      );
      addTearDown(container.dispose);
      container.listen(selectedVmsProvider, (_, __) {});
      return container;
    }

    void select(ProviderContainer container, Set<String> names) {
      container.read(selectedVmsProvider.notifier).set(BuiltSet(names));
    }

    void setVms(ProviderContainer container, List<DetailedInfoItem> vms) {
      container.read(allVmInfosProvider.notifier).state = vms;
    }

    test('deselects vms that are deleted', () {
      final container = buildContainer();
      select(container, {'vm1', 'vm2'});

      setVms(container, [_vm('vm1'), _vm('vm2', status: Status.DELETED)]);

      expect(container.read(selectedVmsProvider), {'vm1'});
    });

    test('deselects vms hidden by the running-only filter after they stop', () {
      final container = buildContainer();
      container.read(runningOnlyProvider.notifier).set(true);
      select(container, {'vm1', 'vm2'});

      setVms(container, [_vm('vm1'), _vm('vm2', status: Status.STOPPED)]);

      expect(container.read(selectedVmsProvider), {'vm1'});
    });

    test('clears the selection when a filter changes', () {
      final container = buildContainer();
      select(container, {'vm1', 'vm2'});

      container.read(searchNameProvider.notifier).set('vm1');

      expect(container.read(selectedVmsProvider), isEmpty);
    });
  });
}
