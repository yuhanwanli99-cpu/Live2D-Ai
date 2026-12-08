import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:live2d_ai_shell/launcher/session_client.dart';
import 'package:live2d_ai_shell/launcher/session_settings_dialog.dart';
import 'package:live2d_ai_shell/ui/theme.dart';

const String _settings = '''
{
  "llm": {"base_url":"http://127.0.0.1:11434/v1", "model":"local-demo"},
  "tts": {"provider":"deepseek", "voice":"stella"},
  "persona": {"system_prompt":"当前提示词", "max_history_pairs":8},
  "action": {},
  "dev_mode":false
}
''';

http.Response _json(String body) => http.Response(
  body,
  200,
  headers: <String, String>{'content-type': 'application/json; charset=utf-8'},
);

Future<void> _open(WidgetTester tester, SessionController controller) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: buildAppTheme(),
      home: Builder(
        builder: (BuildContext context) => TextButton(
          onPressed: () => showDialog<void>(
            context: context,
            builder: (BuildContext context) =>
                SessionSettingsDialog(controller: controller),
          ),
          child: const Text('打开设置'),
        ),
      ),
    ),
  );
  await tester.tap(find.text('打开设置'));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('对话草稿仅在保存时 PATCH 改过的字段', (WidgetTester tester) async {
    final List<Map<String, Object?>> updates = <Map<String, Object?>>[];
    final SessionController controller = SessionController(
      port: 18163,
      client: MockClient((http.Request request) async {
        if (request.method == 'PATCH') {
          expect(request.headers['origin'], 'http://127.0.0.1:18163');
          updates.add(
            jsonDecode(utf8.decode(request.bodyBytes)) as Map<String, Object?>,
          );
          return _json(
            '{"persisted":true,"apply_status":"applied","settings":$_settings}',
          );
        }
        if (request.url.path == '/api/v1/settings') return _json(_settings);
        return _json('{}');
      }),
    )..connected = true;
    addTearDown(controller.close);
    await _open(tester, controller);
    await tester.tap(find.text('对话'));
    await tester.pumpAndSettle();
    expect(find.text('当前提示词'), findsOneWidget);
    await tester.enterText(
      find.widgetWithText(TextField, '系统提示词'),
      '仅用简短句子回答。',
    );
    expect(updates, isEmpty);
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(updates, <Map<String, Object?>>[
      <String, Object?>{
        'persona': <String, Object?>{'system_prompt': '仅用简短句子回答。'},
      },
    ]);
    expect(find.byType(SessionSettingsDialog), findsNothing);
  });

  testWidgets('分别测试已保存的对话服务和语音服务', (WidgetTester tester) async {
    final List<String> probes = <String>[];
    final SessionController controller = SessionController(
      port: 18163,
      client: MockClient((http.Request request) async {
        if (request.method == 'POST') {
          expect(request.headers['origin'], 'http://127.0.0.1:18163');
          probes.add(request.url.path);
          return request.url.path.endsWith('/llm')
              ? _json('{"ok":true,"latency_ms":76}')
              : _json(
                  '{"ok":false,"error":{"code":"auth_failed","message":"语音鉴权失败"}}',
                );
        }
        expect(request.method, 'GET');
        return request.url.path == '/api/v1/settings'
            ? _json(_settings)
            : _json('{}');
      }),
    )..connected = true;
    addTearDown(controller.close);

    await _open(tester, controller);
    final Finder llm = find.text('测试对话连接');
    await tester.ensureVisible(llm);
    await tester.tap(llm);
    await tester.pumpAndSettle();
    expect(find.text('连接成功 · 76 ms'), findsOneWidget);

    final Finder tts = find.text('测试语音连接');
    await tester.ensureVisible(tts);
    await tester.tap(tts);
    await tester.pumpAndSettle();
    expect(find.text('auth_failed · 语音鉴权失败'), findsOneWidget);
    expect(probes, <String>[
      '/api/v1/settings/test/llm',
      '/api/v1/settings/test/tts',
    ]);
  });
  testWidgets('表演倾向草稿单独写入导演配置并保留动作频率', (WidgetTester tester) async {
    final List<Map<String, Object?>> updates = <Map<String, Object?>>[];
    final SessionController controller = SessionController(
      port: 18163,
      client: MockClient((http.Request request) async {
        if (request.method == 'POST') {
          expect(request.url.path, '/api/v1/mods/director/config');
          expect(request.headers['origin'], 'http://127.0.0.1:18163');
          updates.add(
            jsonDecode(utf8.decode(request.bodyBytes)) as Map<String, Object?>,
          );
          return _json('{"ok":true}');
        }
        expect(request.method, 'GET');
        if (request.url.path == '/api/v1/settings') return _json(_settings);
        if (request.url.path == '/api/v1/mods/director/config') {
          return _json(
            '{"config":{"motion_bias":"normal","motion_rate":"sparse"}}',
          );
        }
        return _json('{}');
      }),
    )..connected = true;
    addTearDown(controller.close);
    await _open(tester, controller);
    await tester.tap(find.text('表演'));
    await tester.pumpAndSettle();
    final Finder bias = find.text('平常');
    await tester.ensureVisible(bias);
    await tester.tap(bias);
    await tester.pumpAndSettle();
    await tester.tap(find.text('主动').last);
    await tester.pumpAndSettle();
    expect(updates, isEmpty);
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(updates, <Map<String, Object?>>[
      <String, Object?>{
        'config': <String, Object?>{
          'motion_bias': 'eager',
          'motion_rate': 'sparse',
        },
      },
    ]);
  });
}
