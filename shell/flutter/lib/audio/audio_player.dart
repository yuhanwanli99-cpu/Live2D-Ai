import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:http/http.dart' as http;

import 'stage_clock.dart';

/// 声音由宿主播出。这里读取声卡的播放状态并设置输出音量。
class AudioPlayer {
  AudioPlayer(this.base, this.client);

  final Uri base;
  final http.Client client;
  final pendingState = ValueNotifier<bool>(false);
  final performancePending = ValueNotifier<bool>(false);
  final unlockState = ValueNotifier<bool>(true);
  final _sentenceStarts = StreamController<int?>.broadcast();
  final _clock = StreamController<StageClockSample>.broadcast();
  Timer? _timer;
  Timer? _outputTimer;
  bool _reading = false;
  bool _disposed = false;
  bool _writing = false;
  bool _outputChanged = false;
  int? _epoch;
  int? _sentence;
  int? _interruptedEpoch;
  bool _muted = false;
  double _volume = 1;

  Stream<int?> get sentenceStarts => _sentenceStarts.stream;
  Stream<StageClockSample> get stageClock => _clock.stream;
  bool get hasPending => pendingState.value;
  bool get unlocked => true;
  void unlock() {}

  set muted(bool value) {
    _muted = value;
    _queueOutput();
  }

  set volume(double value) {
    _volume = value.clamp(0.0, 1.0);
    _queueOutput();
  }

  void start() {
    _timer ??= Timer.periodic(const Duration(milliseconds: 100), (_) {
      unawaited(_read());
    });
  }

  Future<void> _read() async {
    if (_disposed || _reading) return;
    _reading = true;
    try {
      final response = await client
          .get(base.resolve('/api/v1/audio/playback'))
          .timeout(const Duration(seconds: 1));
      if (response.statusCode != 200) return;
      final playback = jsonDecode(response.body) as Map<String, dynamic>;
      final current = playback['current'] as Map<String, dynamic>?;
      if (_disposed) return;
      performancePending.value = playback['performance_pending'] == true;
      if (_outputChanged) _queueOutput();
      final epoch = (current?['epoch'] as num?)?.toInt();
      final sentence = (current?['sentence_seq'] as num?)?.toInt();
      if (epoch != null && epoch != _interruptedEpoch && sentence != null) {
        if (_sentence != sentence || _epoch != epoch) {
          _sentenceStarts.add(sentence);
        }
        _epoch = epoch;
        _sentence = sentence;
        pendingState.value = true;
        _clock.add(
          StageClockSample(
            seg: sentence,
            posMs: (current?['position_ms'] as num?)?.toInt() ?? 0,
            playing: true,
          ),
        );
      } else {
        _clearPlayback();
      }
    } catch (_) {
      if (!_disposed) {
        _clearPlayback();
        performancePending.value = false;
      }
    } finally {
      _reading = false;
    }
  }

  void interrupt() {
    _interruptedEpoch = _epoch ?? _interruptedEpoch;
    _clearPlayback();
  }

  void _clearPlayback() {
    if (_sentence != null) {
      _clock.add(StageClockSample(seg: _sentence, posMs: 0, playing: false));
      _sentenceStarts.add(null);
    }
    _epoch = null;
    _sentence = null;
    pendingState.value = false;
  }

  void _queueOutput() {
    _outputChanged = true;
    if (_writing || (_outputTimer?.isActive ?? false)) return;
    _outputTimer = Timer(const Duration(milliseconds: 100), () {
      unawaited(_applyOutput());
    });
  }

  Future<void> _applyOutput() async {
    if (_disposed || !_outputChanged) return;
    _writing = true;
    _outputChanged = false;
    try {
      final response = await client
          .patch(
            base.resolve('/api/v1/audio/output'),
            headers: {'Content-Type': 'application/json'},
            body: jsonEncode({
              'muted': _muted,
              'volume_percent': (_volume * 100).round(),
            }),
          )
          .timeout(const Duration(seconds: 1));
      if (response.statusCode != 200) _outputChanged = true;
    } catch (_) {
      _outputChanged = true;
    } finally {
      _writing = false;
    }
  }

  void dispose() {
    _disposed = true;
    _timer?.cancel();
    _outputTimer?.cancel();
    pendingState.dispose();
    performancePending.dispose();
    unlockState.dispose();
    unawaited(_sentenceStarts.close());
    unawaited(_clock.close());
  }
}
