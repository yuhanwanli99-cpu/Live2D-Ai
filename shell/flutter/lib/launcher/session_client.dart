/// 启动器打开的会话客户端。只打宿主的设置、对话和事件流，不启用桌宠。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:http/http.dart' as http;

class SessionTurn {
  const SessionTurn({required this.role, required this.text});

  final String role;
  final String text;

  Map<String, String> toJson() => <String, String>{'role': role, 'text': text};
}

class SessionController {
  SessionController({
    required this.port,
    http.Client? client,
    this.llmBase,
    this.ttsBase,
  }) : _client = client ?? http.Client();

  final int port;
  final String? llmBase;
  final String? ttsBase;
  final http.Client _client;

  final List<String> calls = <String>[];
  final List<SessionTurn> history = <SessionTurn>[];
  final List<void Function()> _listeners = <void Function()>[];

  void addListener(void Function() listener) => _listeners.add(listener);

  void removeListener(void Function() listener) => _listeners.remove(listener);

  void _notify() {
    for (final void Function() listener in List<void Function()>.of(_listeners)) {
      listener();
    }
  }

  String assistant = '';
  int? textSeq;
  int? audioSeq;
  bool settingSaved = false;
  WebSocket? _socket;

  bool get petEnabled => calls.any((String path) => path.contains('desk-pet'));

  Map<String, String> get _headers => <String, String>{
    'content-type': 'application/json',
    'origin': 'http://127.0.0.1:$port',
  };

  /// 保存一项设置。若给了模型地址，同时写上，宿主才能装配对话。
  Future<void> saveSetting() async {
    final Map<String, Object> body = <String, Object>{'dev_mode': true};
    final String? llm = llmBase;
    final String? tts = ttsBase;
    if (llm != null) {
      body['llm'] = <String, String>{'base_url': llm, 'model': 'session-model'};
    }
    if (tts != null) {
      body['tts'] = <String, String>{'base_url': tts, 'voice': 'alloy'};
    }
    calls.add('/api/v1/settings');
    final http.Response saved = await _client.patch(
      Uri.parse('http://127.0.0.1:$port/api/v1/settings'),
      headers: _headers,
      body: jsonEncode(body),
    );
    if (saved.statusCode != 200) {
      throw HttpException('保存设置失败 ${saved.statusCode} ${saved.body}');
    }
    calls.add('/api/v1/settings');
    final http.Response read = await _client.get(
      Uri.parse('http://127.0.0.1:$port/api/v1/settings'),
    );
    settingSaved = read.statusCode == 200 && read.body.contains('"dev_mode":true');
    _notify();
    if (!settingSaved) {
      throw HttpException('设置没有写上 ${read.statusCode} ${read.body}');
    }
  }

  Future<void> connectEvents() async {
    calls.add('/ws/runtime');
    _socket = await WebSocket.connect(
      'ws://127.0.0.1:$port/ws/runtime',
      headers: <String, dynamic>{'Origin': 'http://127.0.0.1:$port'},
    );
    _socket!.listen((Object? data) {
      if (data is String) {
        takeFrame(data);
      }
    });
  }

  /// 解析宿主事件帧。口型帧和句子帧都带 `sentence_seq`。
  void takeFrame(String raw) {
    final Object? decoded = jsonDecode(raw);
    if (decoded is! Map) {
      return;
    }
    final Map<String, dynamic> frame = Map<String, dynamic>.from(decoded);
    final String? type = frame['type'] as String?;
    final Object? data = frame['data'];
    if (data is! Map) {
      return;
    }
    final Map<String, dynamic> payload = Map<String, dynamic>.from(data);
    final Object? seq = payload['sentence_seq'];
    if (type == 'text_delta' && seq is int) {
      textSeq = seq;
      final String? text = payload['text'] as String?;
      if (text != null && text.isNotEmpty) {
        assistant = text;
      }
    }
    if (type == 'audio' && seq is int) {
      audioSeq = seq;
    }
    _notify();
  }

  /// 发一句。第二次带上本地历史，用来接回上一轮。
  Future<void> say(String text) async {
    assistant = '';
    textSeq = null;
    audioSeq = null;
    calls.add('/api/v1/chat');
    final http.Response response = await _client.post(
      Uri.parse('http://127.0.0.1:$port/api/v1/chat'),
      headers: _headers,
      body: jsonEncode(<String, Object>{
        'text': text,
        'history': history.map((SessionTurn turn) => turn.toJson()).toList(),
      }),
    );
    if (response.statusCode != 200 || !response.body.contains('"accepted":true')) {
      throw HttpException('对话没有受理 ${response.statusCode} ${response.body}');
    }
    history.add(SessionTurn(role: 'user', text: text));
  }

  Future<void> waitForClock(Duration timeout) async {
    final DateTime deadline = DateTime.now().add(timeout);
    while (DateTime.now().isBefore(deadline)) {
      if (textSeq != null && audioSeq != null && assistant.isNotEmpty) {
        if (textSeq != audioSeq) {
          throw HttpException('口型 $audioSeq 和句子 $textSeq 不是同一序号');
        }
        if (history.isEmpty || history.last.role != 'assistant') {
          history.add(SessionTurn(role: 'assistant', text: assistant));
        }
        _notify();
        return;
      }
      await Future<void>.delayed(const Duration(milliseconds: 50));
    }
    throw HttpException('没有在时限内收到同一句的口型和句子');
  }

  Future<void> close() async {
    await _socket?.close();
    _client.close();
  }
}
