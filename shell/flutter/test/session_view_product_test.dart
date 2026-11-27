import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:live2d_ai_shell/launcher/session_client.dart';
import 'package:live2d_ai_shell/launcher/session_view.dart';

void main() {
  testWidgets('会话窗口有输入框、发送、设置与空态提示', (WidgetTester tester) async {
    final SessionController controller = SessionController(
      port: 18999,
      client: MockClient((http.Request request) async {
        return http.Response('{}', 200);
      }),
    );
    await tester.pumpWidget(SessionApp(controller: controller));
    expect(find.text('会话'), findsOneWidget);
    expect(find.text('发送'), findsOneWidget);
    expect(find.text('输入一句话开始对话。'), findsOneWidget);
    expect(find.byTooltip('设置'), findsOneWidget);
    expect(find.text('连接中'), findsOneWidget);
    await controller.close();
  });

  testWidgets('设置对话框预填宿主现有值并可取消', (WidgetTester tester) async {
    final SessionController controller = SessionController(
      port: 18999,
      client: MockClient((http.Request request) async {
        return http.Response('{}', 200);
      }),
    );
    await tester.pumpWidget(SessionApp(controller: controller));
    await tester.tap(find.byTooltip('设置'));
    await tester.pumpAndSettle();
    expect(find.text('会话设置'), findsOneWidget);
    expect(find.text('LLM base_url'), findsOneWidget);
    expect(find.text('保存'), findsOneWidget);
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(find.text('会话设置'), findsNothing);
    await controller.close();
  });
}
