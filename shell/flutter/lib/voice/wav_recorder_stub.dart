import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/services.dart';

import 'asr_audio.dart';
import 'wav_recorder.dart';

WavRecorder? createPlatformWavRecorder() =>
    Platform.isWindows ? _WindowsWavRecorder() : null;

class _WindowsWavRecorder implements WavRecorder {
  static const _channel = MethodChannel('live2d_ai/wav_recorder');

  @override
  Future<void> start() async {
    try {
      await _channel.invokeMethod<void>('start');
    } on PlatformException catch (error) {
      throw error.code == 'no_microphone'
          ? '找不到麦克风，请接入麦克风后再试。'
          : '无法打开麦克风，请检查 Windows 麦克风权限和输入设备。';
    }
  }

  @override
  Future<RecordedAudio?> stop() async {
    final wav = await _channel.invokeMethod<Uint8List>('stop');
    if (wav == null || wav.length <= 44) return null;
    return RecordedAudio(
      wav: wav,
      sampleRate: kAsrSampleRate,
      durationMs: (wav.length - 44) * 1000 ~/ (2 * kAsrSampleRate),
    );
  }

  @override
  Future<void> cancel() => _channel.invokeMethod<void>('cancel');

  @override
  Future<void> dispose() => cancel();
}
