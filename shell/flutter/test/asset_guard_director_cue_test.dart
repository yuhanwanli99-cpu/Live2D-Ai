import 'dart:async';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:live2d_ai_shell/audio/audio_player.dart';
import 'package:live2d_ai_shell/live2d/stage_cancel.dart';

void main() {
  test('无声动作期间可以停止，宿主回位后恢复发送', () async {
    bool performing = true;
    final client = MockClient((request) async {
      expect(request.url.path, '/api/v1/audio/playback');
      return http.Response(jsonEncode({
        'current': null,
        'performance_pending': performing,
      }), 200);
    });
    final player = AudioPlayer(Uri.parse('http://localhost'), client)..start();
    addTearDown(player.dispose);
    Future<void> waitForPerformance(bool expected) async {
      final reached = Completer<void>();
      void onUpdate() {
        if (!reached.isCompleted && player.performancePending.value == expected) {
          reached.complete();
        }
      }
      player.performancePending.addListener(onUpdate);
      try {
        onUpdate();
        await reached.future.timeout(const Duration(seconds: 2));
      } finally {
        player.performancePending.removeListener(onUpdate);
      }
    }
    bool canStop() => canStopPlayback(
      turnInFlight: false,
      audioPending: player.hasPending,
      cuesPending: player.performancePending.value,
    );
    await waitForPerformance(true);
    expect(player.hasPending, isFalse);
    expect(canStop(), isTrue);

    final calls = <String>[];
    await stopPlayback(
      turnInFlight: false,
      reason: 'stop',
      cancelStage: (_) => calls.add('cancel'),
      stopTurn: () async => calls.add('turn'),
      stopTail: () async => calls.add('host'),
    );
    expect(calls, ['cancel', 'host']);
    performing = false;
    await waitForPerformance(false);
    expect(canStop(), isFalse);
  });
}
