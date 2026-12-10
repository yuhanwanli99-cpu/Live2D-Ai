import 'package:fake_async/fake_async.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:live2d_ai_shell/audio/audio_player.dart';

void main() {
  test('宿主播放状态断开时结束当前句，声音保持可用', () {
    fakeAsync((clock) {
      var requests = 0;
      final client = MockClient((request) async {
        expect(request.url.path, '/api/v1/audio/playback');
        if (requests++ == 0) {
          return http.Response(
            '{"current":{"epoch":2,"sentence_seq":5,"position_ms":80}}', 200,
          );
        }
        throw const FormatException('无效播放状态');
      });
      final player = AudioPlayer(Uri.http('127.0.0.1:18080'), client);
      final playing = <bool>[];
      final subscription = player.stageClock.listen((sample) => playing.add(sample.playing));
      player.start();
      clock.elapse(const Duration(milliseconds: 200));
      expect(playing, [true, false]);
      expect(player.hasPending, isFalse);
      expect(player.unlocked, isTrue);
      subscription.cancel();
      player.dispose();
      client.close();
    });
  });
}
