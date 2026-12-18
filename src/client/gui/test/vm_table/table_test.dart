import 'package:flutter/material.dart' hide Table;
import 'package:flutter_test/flutter_test.dart';
import 'package:multipass_gui/vm_table/table.dart';

const fruits = ['banana', 'kiwi', 'apple'];

TableHeader<String> nameHeader() => TableHeader(
      name: 'Name',
      sortKey: (s) => s,
      width: 120,
      minWidth: 60,
      cellBuilder: (s) => Text(s),
    );

TableHeader<String> lengthHeader() => TableHeader(
      name: 'Length',
      sortKey: (s) => '${s.length}',
      width: 120,
      minWidth: 60,
      cellBuilder: (s) => Text('${s.length}'),
    );

TableHeader<String> staticHeader() => TableHeader(
      name: 'Static',
      width: 120,
      minWidth: 60,
      cellBuilder: (s) => Text(s.toUpperCase()),
    );

Widget buildWidget(
  List<TableHeader<String>> headers, {
  List<Widget>? finalRow,
}) {
  return MaterialApp(
    home: Scaffold(
      body: SizedBox(
        width: 600,
        height: 300,
        child: Table<String>(
          headers: headers,
          data: fruits,
          finalRow: finalRow,
        ),
      ),
    ),
  );
}

Future<void> tapHeader(WidgetTester tester, String name,
    {int times = 1}) async {
  for (var i = 0; i < times; i++) {
    await tester.tap(find.text(name));
    await tester.pump();
  }
}

List<String> renderedOrder(WidgetTester tester) => fruits.toList()
  ..sort(
    (a, b) => tester
        .getTopLeft(find.text(a))
        .dy
        .compareTo(tester.getTopLeft(find.text(b)).dy),
  );

Finder sortArrow({required bool ascending}) => find.byIcon(
      ascending ? Icons.arrow_drop_up_rounded : Icons.arrow_drop_down_rounded,
    );

Finder arrowIn(String headerName) => find.descendant(
      of: find
          .ancestor(of: find.text(headerName), matching: find.byType(Stack))
          .first,
      matching: find.byType(Icon),
    );

void main() {
  group('Table sorting', () {
    testWidgets('shows data unsorted and without a sort arrow initially',
        (tester) async {
      await tester.pumpWidget(buildWidget([nameHeader()]));

      expect(renderedOrder(tester), fruits);
      expect(find.byType(Icon), findsNothing);
    });

    testWidgets('first tap sorts ascending', (tester) async {
      await tester.pumpWidget(buildWidget([nameHeader()]));

      await tapHeader(tester, 'Name');

      expect(renderedOrder(tester), ['apple', 'banana', 'kiwi']);
      expect(sortArrow(ascending: true), findsOneWidget);
    });

    testWidgets('second tap sorts descending', (tester) async {
      await tester.pumpWidget(buildWidget([nameHeader()]));

      await tapHeader(tester, 'Name', times: 2);

      expect(renderedOrder(tester), ['kiwi', 'banana', 'apple']);
      expect(sortArrow(ascending: false), findsOneWidget);
    });

    testWidgets('third tap restores the original order', (tester) async {
      await tester.pumpWidget(buildWidget([nameHeader()]));

      await tapHeader(tester, 'Name', times: 3);

      expect(renderedOrder(tester), fruits);
      expect(find.byType(Icon), findsNothing);
    });

    testWidgets('tapping another sortable column sorts it ascending',
        (tester) async {
      await tester.pumpWidget(buildWidget([nameHeader(), lengthHeader()]));

      await tapHeader(tester, 'Name', times: 2);
      await tapHeader(tester, 'Length');

      expect(renderedOrder(tester), ['kiwi', 'apple', 'banana']);
      expect(sortArrow(ascending: true), findsOneWidget);
      expect(arrowIn('Length'), findsOneWidget);
      expect(arrowIn('Name'), findsNothing);
    });

    testWidgets('tapping a non-sortable column keeps the current sort',
        (tester) async {
      await tester.pumpWidget(buildWidget([nameHeader(), staticHeader()]));

      await tapHeader(tester, 'Name');
      await tapHeader(tester, 'Static');

      expect(renderedOrder(tester), ['apple', 'banana', 'kiwi']);
      expect(arrowIn('Name'), findsOneWidget);
      expect(arrowIn('Static'), findsNothing);
    });

    testWidgets('keeps the final row below the sorted data', (tester) async {
      await tester.pumpWidget(
        buildWidget([nameHeader()], finalRow: const [Text('Total')]),
      );

      await tapHeader(tester, 'Name', times: 2);

      final lastDataRow = tester.getTopLeft(find.text('apple')).dy;
      expect(lastDataRow, lessThan(tester.getTopLeft(find.text('Total')).dy));
    });

    testWidgets(
        'keeps sorting the same column when a preceding column is removed',
        (tester) async {
      final name = nameHeader();
      final static = staticHeader();
      await tester.pumpWidget(buildWidget([lengthHeader(), name, static]));
      await tapHeader(tester, 'Name');

      await tester.pumpWidget(buildWidget([name, static]));

      expect(renderedOrder(tester), ['apple', 'banana', 'kiwi']);
      expect(arrowIn('Name'), findsOneWidget);
      expect(arrowIn('Static'), findsNothing);
    });

    testWidgets('stops sorting when the sorted column is removed',
        (tester) async {
      final name = nameHeader();
      await tester.pumpWidget(buildWidget([lengthHeader(), name]));
      await tapHeader(tester, 'Length');

      await tester.pumpWidget(buildWidget([name]));

      expect(renderedOrder(tester), fruits);
      expect(find.byType(Icon), findsNothing);
    });
  });

  group('Table column resizing', () {
    final resizeHandle = find.byWidgetPredicate(
      (w) => w is GestureDetector && w.onHorizontalDragUpdate != null,
    );

    testWidgets('dragging the handle resizes the column by the drag distance',
        (tester) async {
      final header = nameHeader();
      await tester.pumpWidget(buildWidget([header]));

      await tester.drag(resizeHandle, const Offset(50, 0));
      await tester.pump();

      expect(header.width, 170);
    });

    testWidgets('consecutive drags accumulate', (tester) async {
      final header = nameHeader();
      await tester.pumpWidget(buildWidget([header]));

      await tester.drag(resizeHandle, const Offset(50, 0));
      await tester.pump();
      await tester.drag(resizeHandle, const Offset(-30, 0));
      await tester.pump();

      expect(header.width, 140);
    });

    testWidgets('does not shrink the column below its minimum width',
        (tester) async {
      final header = nameHeader();
      await tester.pumpWidget(buildWidget([header]));

      await tester.drag(resizeHandle, const Offset(-500, 0));
      await tester.pump();

      expect(header.width, header.minWidth);
    });
  });
}
