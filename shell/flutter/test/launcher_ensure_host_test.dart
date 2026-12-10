import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/launcher/host_port.dart';
import 'package:live2d_ai_shell/launcher/launcher_io.dart';

/// 按脚本回答就绪探测。脚本用完之后一直回最后一个值。
class ScriptedProbe implements ReadyProbe {
  ScriptedProbe(this._answers);

  final List<bool> _answers;
  int calls = 0;

  @override
  Future<bool> isReady(int port) async {
    final bool answer = calls < _answers.length
        ? _answers[calls]
        : _answers.last;
    calls += 1;
    return answer;
  }
}

/// 只记账、不真拉进程的进程端口。
class RecordingHostProcess implements HostProcessPort {
  final List<String> startedExe = <String>[];
  final List<int> startedPorts = <int>[];
  bool alive = false;

  @override
  Future<StartedHost> start({
    required String exePath,
    required int port,
  }) async {
    alive = true;
    startedExe.add(exePath);
    startedPorts.add(port);
    return StartedHost(pid: 4242, exePath: exePath, output: () => '');
  }

  @override
  Future<bool> isAlive(int pid) async => alive;

  @override
  Future<bool> owns(int pid, String exePath) async => alive;

  @override
  Future<void> stop(int pid) async {
    alive = false;
  }
}

void main() {
  group('会话入口自起宿主', () {
    test('宿主已经在听：返回 null，不拉起第二份', () async {
      final RecordingHostProcess processes = RecordingHostProcess();
      final int? pid = await ensureHostListening(
        18240,
        probe: ScriptedProbe(<bool>[true]),
        processes: processes,
        findExe: () => '/nowhere/live2d-ai-desktop',
        readyTimeout: const Duration(seconds: 2),
        pollGap: const Duration(milliseconds: 5),
      );
      expect(pid, isNull, reason: '已经在听时必须复用，不能报成自己拉起的');
      expect(processes.startedPorts, isEmpty, reason: '已经在听时不许再拉进程');
    });

    test('拉起后等到就绪：返回这次拉起的 pid', () async {
      final RecordingHostProcess processes = RecordingHostProcess();
      final ScriptedProbe probe = ScriptedProbe(<bool>[false, false, true]);
      final int? pid = await ensureHostListening(
        18240,
        probe: probe,
        processes: processes,
        findExe: () => '/fake/live2d-ai-desktop',
        readyTimeout: const Duration(seconds: 2),
        pollGap: Duration.zero,
      );
      expect(pid, 4242);
      expect(processes.startedPorts, <int>[18240]);
      expect(processes.startedExe, <String>['/fake/live2d-ai-desktop']);
      expect(probe.calls, greaterThanOrEqualTo(3));
    });

    test('直到超时都没就绪：抛 HttpException，不谎报拉起成功', () async {
      final RecordingHostProcess processes = RecordingHostProcess();
      final ScriptedProbe probe = ScriptedProbe(<bool>[false]);
      await expectLater(
        ensureHostListening(
          18240,
          probe: probe,
          processes: processes,
          findExe: () => '/fake/live2d-ai-desktop',
          readyTimeout: const Duration(milliseconds: 40),
          pollGap: const Duration(milliseconds: 5),
        ),
        throwsA(
          isA<HttpException>().having(
            (HttpException e) => e.message,
            'message',
            contains('未在时限内就绪'),
          ),
        ),
      );
      expect(processes.startedPorts, <int>[18240], reason: '超时也要如实报告拉过一次');
      expect(probe.calls, greaterThan(1), reason: '必须在时限内反复探测');
    });

    test('找不到宿主程序：抛 HttpException，不拉起任何进程', () async {
      final RecordingHostProcess processes = RecordingHostProcess();
      await expectLater(
        ensureHostListening(
          18240,
          probe: ScriptedProbe(<bool>[false]),
          processes: processes,
          findExe: () => null,
        ),
        throwsA(
          isA<HttpException>().having(
            (HttpException e) => e.message,
            'message',
            contains('找不到宿主程序'),
          ),
        ),
      );
      expect(processes.startedPorts, isEmpty);
    });
  });
}
