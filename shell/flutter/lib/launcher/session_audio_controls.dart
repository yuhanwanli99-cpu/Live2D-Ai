import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:http/http.dart' as http;

import '../ui/inline_notice.dart';

/// Controls the host process's native speech output for the current session.
class SessionAudioControls extends StatelessWidget {
  const SessionAudioControls({
    super.key,
    required this.port,
    required this.enabled,
  });

  final int port;
  final bool enabled;

  @override
  Widget build(BuildContext context) => IconButton(
    tooltip: '语音输出',
    icon: const Icon(Icons.volume_up_outlined),
    onPressed: !enabled
        ? null
        : () => showDialog<void>(
            context: context,
            builder: (BuildContext context) => _AudioDialog(port: port),
          ),
  );
}

class _AudioDialog extends StatefulWidget {
  const _AudioDialog({required this.port});

  final int port;

  @override
  State<_AudioDialog> createState() => _AudioDialogState();
}

class _AudioDialogState extends State<_AudioDialog> {
  final http.Client _client = http.Client();
  late final Uri _endpoint;
  _OutputLevel? _level;
  String? _error;
  bool _pending = false;
  double _draftVolume = 100;

  @override
  void initState() {
    super.initState();
    _endpoint = Uri.http('127.0.0.1:${widget.port}', '/api/v1/audio/output');
    unawaited(_request());
  }

  Future<void> _request({int? volume, bool? muted}) async {
    if (_pending) return;
    setState(() {
      _pending = true;
      _error = null;
    });
    try {
      final bool reading = volume == null && muted == null;
      final http.Response response =
          await (reading
                  ? _client.get(_endpoint)
                  : _client.patch(
                      _endpoint,
                      headers: <String, String>{
                        'Origin': _endpoint.origin,
                        'Content-Type': 'application/json',
                      },
                      body: jsonEncode(<String, Object>{
                        'volume_percent': ?volume,
                        'muted': ?muted,
                      }),
                    ))
              .timeout(const Duration(seconds: 5));
      if (response.statusCode != 200) {
        throw StateError('宿主返回 HTTP ${response.statusCode}');
      }
      final _OutputLevel level = _OutputLevel.fromJson(
        jsonDecode(response.body) as Map<String, dynamic>,
      );
      if (!mounted) return;
      setState(() {
        _level = level;
        _draftVolume = level.volume.toDouble();
      });
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _draftVolume = _level?.volume.toDouble() ?? 100;
        _error = '无法更新语音输出。请重试。';
      });
    } finally {
      if (mounted) setState(() => _pending = false);
    }
  }

  @override
  void dispose() {
    _client.close();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final _OutputLevel? level = _level;
    final bool available = level?.available == true;
    final bool locked = level?.forcedMuted == true;
    final bool editable = available && !_pending && !locked;
    return AlertDialog(
      title: const Text('语音输出'),
      scrollable: true,
      content: SizedBox(
        width: 340,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            if (_pending) const LinearProgressIndicator(),
            if (_error case final String error)
              InlineNotice(
                message: error,
                actions: <NoticeAction>[
                  NoticeAction(label: '重试', onPressed: () => _request()),
                ],
              ),
            if (level != null && !available)
              InlineNotice(
                message: '原生音频设备当前不可用。',
                actions: <NoticeAction>[
                  NoticeAction(label: '重新检查', onPressed: () => _request()),
                ],
              ),
            if (locked) const InlineNotice(message: '宿主以强制静音模式启动。'),
            if (available) ...<Widget>[
              Text('音量 ${_draftVolume.round()}%'),
              Semantics(
                label: '语音音量',
                child: Slider(
                  value: _draftVolume,
                  max: 100,
                  divisions: 100,
                  label: '${_draftVolume.round()}%',
                  onChanged: editable
                      ? (double value) => setState(() => _draftVolume = value)
                      : null,
                  onChangeEnd: !editable
                      ? null
                      : (double value) {
                          if (value.round() != level!.volume) {
                            unawaited(_request(volume: value.round()));
                          }
                        },
                ),
              ),
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                title: const Text('静音'),
                value: locked || level!.muted,
                onChanged: editable
                    ? (bool muted) => unawaited(_request(muted: muted))
                    : null,
              ),
            ],
          ],
        ),
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('完成'),
        ),
      ],
    );
  }
}

class _OutputLevel {
  _OutputLevel.fromJson(Map<String, dynamic> json)
    : available = json['available'] as bool,
      volume = json['volume_percent'] as int,
      muted = json['muted'] as bool,
      forcedMuted = json['forced_muted'] as bool;

  final bool available;
  final int volume;
  final bool muted;
  final bool forcedMuted;
}
