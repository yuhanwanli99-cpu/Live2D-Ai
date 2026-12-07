import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:live2d_ai_shell/launcher/session_client.dart';

void main() {
  group('事件帧', () {
    test('text_delta 按句追加，turn_state 收口', () {
      final SessionController session = SessionController(port: 18999);
      session.takeFrame(
        jsonEncode(<String, Object>{
          'type': 'text_delta',
          'data': <String, Object>{'sentence_seq': 1, 'text': '第一句。'},
        }),
      );
      session.takeFrame(
        jsonEncode(<String, Object>{
          'type': 'text_delta',
          'data': <String, Object>{'sentence_seq': 2, 'text': '第二句。'},
        }),
      );
      expect(session.assistant, '第一句。第二句。');
      expect(session.textSeq, 2);
      session.takeFrame(
        jsonEncode(<String, Object>{
          'type': 'turn_state',
          'data': <String, Object>{'status': 'completed'},
        }),
      );
      expect(session.turnDone, isTrue);
      expect(session.turnFailed, isFalse);
    });

    test('error 帧可见；text_fallback 标记未收尾', () {
      final SessionController session = SessionController(port: 18999);
      session.takeFrame(
        jsonEncode(<String, Object>{
          'type': 'error',
          'data': <String, Object>{
            'code': 'tts_transport',
            'message': 'TTS 连接失败',
          },
        }),
      );
      expect(session.errorText, contains('tts_transport'));
      expect(session.turnFailed, isTrue);

      final SessionController fallback = SessionController(port: 18999);
      fallback.takeFrame(
        jsonEncode(<String, Object>{
          'type': 'text_fallback',
          'data': <String, Object>{'text': '兜底正文'},
        }),
      );
      expect(fallback.assistant, '兜底正文');
      expect(fallback.incomplete, isTrue);
      expect(fallback.turnFailed, isTrue);
    });
  });

  test('发送被拒保留重试机会，成功回合提供完整双方上下文', () async {
    bool accept = false;
    final List<Object?> histories = <Object?>[];
    final SessionController session = SessionController(
      port: 18999,
      client: MockClient((http.Request request) async {
        final Map<String, dynamic> body =
            jsonDecode(request.body) as Map<String, dynamic>;
        histories.add(body['history']);
        return accept
            ? http.Response('{"accepted":true}', 200)
            : http.Response('{}', 503);
      }),
    );
    addTearDown(session.close);

    expect(await session.send('第一问'), isFalse);
    expect(session.lines, isEmpty);
    expect(session.busy, isFalse);
    accept = true;
    expect(await session.send('第一问'), isTrue);
    session.takeFrame(
      '{"type":"text_delta","data":{"sentence_seq":1,"text":"第一答"}}',
    );
    session.takeFrame('{"type":"turn_state","data":{"status":"completed"}}');
    expect(await session.waitForTurn(const Duration(seconds: 1)), isTrue);
    expect(await session.send('第二问'), isTrue);
    expect(histories.last, <Object?>[
      <String, String>{'role': 'user', 'text': '第一问'},
      <String, String>{'role': 'assistant', 'text': '第一答'},
    ]);
  });

  test('原生模型 API 发送同源头，并接受中文导入路径', () async {
    final SessionController session = SessionController(
      port: 18999,
      client: MockClient((http.Request request) async {
        expect(request.headers['origin'], 'http://127.0.0.1:18999');
        if (request.url.path.endsWith('/import')) {
          expect(jsonDecode(request.body), <String, String>{
            'source_model3_path': 'D:/示例/模型.model3.json',
          });
          return http.Response('{"id":"model-a"}', 201);
        }
        expect(request.url.path, '/api/v1/models/deactivate');
        return http.Response('', 204);
      }),
    );
    addTearDown(session.close);
    expect(await session.models.importLocal('D:/示例/模型.model3.json'), 'model-a');
    await session.models.deactivate();
  });

  group('设置', () {
    test('loadSettings 读宿主现有值，不写盘', () async {
      int requests = 0;
      final MockClient client = MockClient((http.Request request) async {
        requests += 1;
        expect(request.method, 'GET');
        return http.Response(
          jsonEncode(<String, Object>{
            'dev_mode': true,
            'llm': <String, Object>{
              'base_url': 'https://api.deepseek.com/v1',
              'model': 'deepseek-flash',
            },
            'tts': <String, Object>{
              'base_url': 'http://127.0.0.1:8011/v1',
              'voice': 'dafeiyu',
            },
          }),
          200,
        );
      });
      final SessionController session = SessionController(
        port: 18999,
        client: client,
      );
      expect(await session.loadSettings(), isTrue);
      expect(requests, 1);
      expect(session.settings.llmModel, 'deepseek-flash');
      expect(session.settings.ttsVoice, 'dafeiyu');
      expect(session.settings.devMode, isTrue);
    });

    test('saveSettings 显式 PATCH 并更新内存', () async {
      Map<String, dynamic>? sent;
      final MockClient client = MockClient((http.Request request) async {
        expect(request.method, 'PATCH');
        sent = jsonDecode(request.body) as Map<String, dynamic>;
        return http.Response('{"persisted":true}', 200);
      });
      final SessionController session = SessionController(
        port: 18999,
        client: client,
      );
      await session.saveSettings(
        const SessionSettings(
          llmBaseUrl: 'http://127.0.0.1:18241/v1',
          llmModel: 'session-model',
          ttsBaseUrl: 'http://127.0.0.1:8011/v1',
          ttsVoice: 'dafeiyu',
        ),
      );
      expect(sent, isNotNull);
      expect(sent!['dev_mode'], isFalse);
      expect(
        (sent!['llm'] as Map<String, dynamic>)['base_url'],
        'http://127.0.0.1:18241/v1',
      );
      expect(session.settings.llmModel, 'session-model');
      expect(session.settingSaved, isTrue);
    });
  });
}
