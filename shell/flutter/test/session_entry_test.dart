import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/launcher/launcher_io.dart';
import 'package:live2d_ai_shell/launcher/session_client.dart';

void main() {
  final hostExe = Platform.environment['LIVE2D_AI_HOST'];
  test('启动器的会话入口对宿主保存设置、完成回合并接回', () async {
    final int hostPort = await _freePort();
    final int upstreamPort = await _freePort();
    final Directory temp = Directory.systemTemp.createTempSync('l2d-session');
    final File logFile = File('${temp.path}/upstream.log');
    final String mock = File('test/support/mock_upstream.py').absolute.path;
    final python = Platform.environment['LIVE2D_AI_TEST_PYTHON'] ??
        (Platform.isWindows ? 'python' : 'python3');
    Process? upstream;
    Process? host;
    final SessionController session = SessionController(
      port: hostPort,
      llmBase: 'http://127.0.0.1:$upstreamPort/v1',
      ttsBase: 'http://127.0.0.1:$upstreamPort/v1',
    );
    try {
      final nativeHost = await File(hostExe!).copy(
        '${temp.path}/live2d-ai-desktop${Platform.isWindows ? ".exe" : ""}',
      );
      upstream = await Process.start(python, [mock, '$upstreamPort', logFile.path]);
      unawaited(upstream.stdout.drain<void>());
      unawaited(upstream.stderr.drain<void>());
      host = await Process.start(
        nativeHost.absolute.path,
        ['--web', '--http-port', '$hostPort'],
        workingDirectory: temp.path,
        environment: {
          'APPDATA': temp.path,
          'LOCALAPPDATA': temp.path,
          'XDG_CONFIG_HOME': temp.path,
          'XDG_DATA_HOME': temp.path,
          'LIVE2D_AI_ENV_FILE': '${temp.path}/.env',
          'LIVE2D_AI_WEB_AUDIO': 'browser',
        },
      );
      unawaited(host.stdout.drain<void>());
      unawaited(host.stderr.drain<void>());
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
      for (final child in [host, upstream].whereType<Process>()) {
        child.kill();
        await child.exitCode.timeout(const Duration(seconds: 5));
      }
      await temp.delete(recursive: true);
    }
  }, skip: hostExe == null ? '需要 LIVE2D_AI_HOST 指向本机 Rust 构建产物' : false,
     timeout: const Timeout(Duration(seconds: 60)));
}

Future<int> _freePort() async {
  final socket = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
  final port = socket.port;
  await socket.close();
  return port;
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
