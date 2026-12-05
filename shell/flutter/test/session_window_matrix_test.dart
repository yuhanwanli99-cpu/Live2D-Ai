import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:live2d_ai_shell/launcher/session_client.dart';
import 'package:live2d_ai_shell/launcher/session_view.dart';

/// C3（2026-12-06）：会话窗口的尺寸/字号矩阵。
///
/// 交接要求覆盖 420x420 与 420x320 两种下限窗口、以及 200% 字号。
/// Flutter 的 RenderFlex overflow 会以异常形式让测试失败，所以「无异常」
/// 就是「没有把输入区 / 工具栏挤爆」的机器判据。

SessionController _controller() => SessionController(
      port: 18999,
      client: MockClient((http.Request request) async {
        return http.Response('{}', 200);
      }),
    );

Future<void> _pumpSession(
  WidgetTester tester,
  Size logicalSize, {
  double textScale = 1.0,
}) async {
  tester.view.physicalSize = logicalSize;
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  tester.platformDispatcher.textScaleFactorTestValue = textScale;
  addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
  final SessionController controller = _controller();
  addTearDown(controller.close);
  await tester.pumpWidget(SessionApp(controller: controller));
  await tester.pump();
}

void main() {
  for (final Size size in <Size>[const Size(420, 320), const Size(420, 420)]) {
    for (final double scale in <double>[1.0, 2.0]) {
      testWidgets(
        '会话窗口 ${size.width.toInt()}x${size.height.toInt()} @${scale}x 无溢出且核心控件可见',
        (WidgetTester tester) async {
          await _pumpSession(tester, size, textScale: scale);
          expect(tester.takeException(), isNull);
          expect(find.text('发送'), findsOneWidget);
          expect(find.byTooltip('设置'), findsOneWidget);
        },
      );
    }
  }

  testWidgets('420x320 @2x 下长草稿不丢字、发送按钮仍可见', (WidgetTester tester) async {
    await _pumpSession(tester, const Size(420, 320), textScale: 2.0);
    final Finder field = find.byType(TextField);
    expect(field, findsOneWidget);
    // 会话输入框是单行、回车即发送（不是多行编辑器）：草稿内容必须原样保留，
    // 换行按单行控件语义被抹平。多行草稿场景归设置对话框/聊天记录，不在此框。
    final String draft = List<String>.filled(10, '这是一句很长的草稿').join();
    await tester.enterText(field, draft);
    await tester.pump();
    expect(tester.widget<TextField>(field).controller!.text, draft);
    expect(tester.takeException(), isNull);
    expect(find.text('发送'), findsOneWidget);
  });
}
