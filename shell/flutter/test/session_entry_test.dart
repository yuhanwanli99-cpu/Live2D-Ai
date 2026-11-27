import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/launcher/launcher_io.dart';
import 'package:live2d_ai_shell/launcher/session_client.dart';

void main() {
  test('启动器的会话入口对宿主保存设置、完成回合并接回', () async {
    const int hostPort = 18240;
    const int upstreamPort = 18241;
    final Directory temp = Directory.systemTemp.createTempSync('l2d-session');
    final File logFile = File('${temp.path}/upstream.log');
    final String mock = File('test/support/mock_upstream.py').absolute.path.replaceAll('\\', '/');
    final String wslMock = '/mnt/${mock[0].toLowerCase()}${mock.substring(2)}';
    final String wslLog = '/mnt/${logFile.path[0].toLowerCase()}${logFile.path.substring(2).replaceAll('\\', '/')}';
    final Process upstream = await Process.start('wsl.exe', <String>[
      '-d',
      'Ubuntu',
      '-e',
      'python3',
      wslMock,
      '$upstreamPort',
      wslLog,
    ]);
    final Process host = await Process.start('wsl.exe', <String>[
      '-d',
      'Ubuntu',
      '-e',
      '/home/skystar/Live2D-Ai-companion/target/debug/live2d-ai-desktop',
      '--web',
      '--http-port',
      '$hostPort',
    ]);
    final SessionController session = SessionController(
      port: hostPort,
      llmBase: 'http://127.0.0.1:$upstreamPort/v1',
      ttsBase: 'http://127.0.0.1:$upstreamPort/v1',
    );
    try {
      await _waitStatus(hostPort);
      expect(
        DesktopSessionOpener.arguments(hostPort),
        <String>['--session', '--port', '$hostPort'],
      );
      await session.saveSetting();
      expect(session.settingSaved, isTrue);
      await session.connectEvents();
      await session.say('你好');
      await session.waitForClock(const Duration(seconds: 20));
      final String firstReply = session.assistant;
      expect(firstReply, isNotEmpty);
      expect(session.textSeq, session.audioSeq);
      await session.say('再说一句');
      await session.waitForClock(const Duration(seconds: 20));
      final String seen = logFile.readAsStringSync();
      expect(seen.contains(firstReply), isTrue, reason: seen);
      expect(session.petEnabled, isFalse);
      expect(session.calls.where((String path) => path.contains('desk-pet')), isEmpty);
    } finally {
      await session.close();
      host.kill();
      upstream.kill();
    }
  }, timeout: const Timeout(Duration(seconds: 60)));
}

Future<void> _waitStatus(int port) async {
  final HttpClient client = HttpClient();
  for (var i = 0; i < 40; i++) {
    try {
      final HttpClientRequest request = await client.getUrl(
        Uri.parse('http://127.0.0.1:$port/api/v1/app/status'),
      );
      final HttpClientResponse response = await request.close();
      final String body = await utf8.decodeStream(response);
      if (response.statusCode == 200 && body.contains('"version"')) {
        client.close(force: true);
        return;
      }
    } catch (_) {}
    await Future<void>.delayed(const Duration(milliseconds: 250));
  }
  client.close(force: true);
  fail('宿主没有就绪');
}
