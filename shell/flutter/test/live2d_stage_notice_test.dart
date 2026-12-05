import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:live2d_ai_shell/live2d/live2d_stage.dart';
import 'package:live2d_ai_shell/live2d/live2d_transport.dart';
import 'package:live2d_ai_shell/ui/theme.dart';

class _FakeTransport implements Live2DTransport {
  final StreamController<String> _events = StreamController<String>.broadcast();
  final List<String> sent = <String>[];

  @override
  Stream<String> get events => _events.stream;

  @override
  Future<void> send(String json) async => sent.add(json);

  @override
  Future<void> dispose() async {
    await _events.close();
  }

  void emit(String frame) => _events.add(frame);
}

class _Harness extends StatelessWidget {
  const _Harness({required this.stageKey, required this.onNotice});

  final GlobalKey<Live2DStageState> stageKey;
  final ValueChanged<String?> onNotice;

  @override
  Widget build(BuildContext context) => MaterialApp(
    theme: buildAppTheme(),
    home: Scaffold(
      body: Live2DStage(key: stageKey, onStageNotice: onNotice),
    ),
  );
}

void main() {
  testWidgets('no-model/model-missing → onStageNotice；loaded 后清空', (
    WidgetTester tester,
  ) async {
    final GlobalKey<Live2DStageState> stageKey =
        GlobalKey<Live2DStageState>();
    final List<String?> notices = <String?>[];
    await tester.pumpWidget(
      _Harness(stageKey: stageKey, onNotice: notices.add),
    );
    final _FakeTransport transport = _FakeTransport();
    stageKey.currentState!.debugAttachTransport(transport);
    await tester.pump();

    transport.emit('{"type":"ready"}');
    await tester.pump();
    transport.emit(
      '{"type":"no-model","message":"未导入模型：请在 设置 → 模型库 导入并激活"}',
    );
    await tester.pump();
    expect(notices.last, contains('未导入模型'));

    transport.emit('{"type":"loading","model":{"id":"neko","url":"/models/neko/x.model3.json"}}');
    await tester.pump();
    transport.emit('{"type":"loaded","url":"/models/neko/x.model3.json"}');
    await tester.pump();
    expect(notices.last, isNull, reason: 'loaded 后提示必须清空');
  });
}
