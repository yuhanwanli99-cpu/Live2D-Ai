import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:live2d_ai_shell/live2d/live2d_bridge.dart';
import 'package:live2d_ai_shell/ui/stage_host.dart';
import 'package:live2d_ai_shell/ui/theme.dart';

Widget _host({
  required Live2DBridgePhase phase,
  String? notice,
  String? error,
}) {
  return MaterialApp(
    theme: buildAppTheme(),
    home: Scaffold(
      body: StageHost(
        stage: const SizedBox.expand(),
        phase: phase,
        notice: notice,
        errorMessage: error,
        onRetry: () {},
      ),
    ),
  );
}

void main() {
  testWidgets('无模型提示在 ready 时可见，且不是错误覆盖层', (WidgetTester tester) async {
    await tester.pumpWidget(
      _host(phase: Live2DBridgePhase.ready, notice: '未导入模型：请在 设置 → 模型库 导入并激活'),
    );
    expect(find.textContaining('未导入模型'), findsOneWidget);
    expect(find.text('模型加载失败'), findsNothing);
    expect(find.text('重试'), findsNothing, reason: '无模型不是故障，不给重试按钮');
  });

  testWidgets('加载中/错误态不叠加无模型提示', (WidgetTester tester) async {
    await tester.pumpWidget(
      _host(phase: Live2DBridgePhase.loading, notice: '未导入模型'),
    );
    expect(find.textContaining('未导入模型'), findsNothing);

    await tester.pumpWidget(
      _host(
        phase: Live2DBridgePhase.error,
        notice: '未导入模型',
        error: '模型文件被删，请重新导入',
      ),
    );
    expect(find.text('模型加载失败'), findsOneWidget);
    expect(find.textContaining('模型文件被删'), findsOneWidget);
    expect(find.textContaining('未导入模型'), findsNothing);
  });

  testWidgets('notice 为 null 时不出现提示（web 路径行为不变）', (WidgetTester tester) async {
    await tester.pumpWidget(_host(phase: Live2DBridgePhase.ready));
    expect(find.byType(Semantics), findsWidgets);
    expect(find.textContaining('未导入模型'), findsNothing);
  });
}
