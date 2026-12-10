/// 启动器打开的会话客户端：设置读写、对话回合、事件流与渲染诊断。
///
/// M2（2026-11-27）产品入口：不再自动改设置、不再靠诊断参数发消息。
/// 入口只读现有设置（loadSettings），用户显式保存（saveSettings）；
/// say/saveSetting 保留给 --say/--out 诊断路径与既有集成测试。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:http/http.dart' as http;

import '../api/api_client.dart';
import '../api/env_api.dart';
import '../api/models_api.dart';
import '../api/mods_api.dart';
import '../api/settings_models.dart';
import '../chat/chat_history.dart';
import '../chat/chat_message.dart';
import '../chat/chat_session.dart';
import 'config_dir.dart';
import 'launcher_io.dart' show directoryIsWritable;

import '../data/chat_archive_file.dart';

export '../data/chat_archive_file.dart' show SessionHistoryFile;

part 'session_history.dart';

const _sessionPollInterval = Duration(milliseconds: 50);

/// 一条已完成的会话行（用户 / 助手）。
class ChatLine {
  const ChatLine({required this.role, required this.text, this.reasoning = ''});

  final String role;
  final String text;
  final String reasoning;
}

/// 宿主里现有的对话服务设置（只读展示 + 显式保存用）。
class SessionSettings {
  const SessionSettings({
    this.llmBaseUrl = '',
    this.llmModel = '',
    this.ttsBaseUrl = '',
    this.ttsVoice = '',
    this.ttsProvider,
    this.showReasoning = false,
    this.devMode = false,
  });

  final String llmBaseUrl;
  final String llmModel;
  final String ttsBaseUrl;
  final String ttsVoice;
  final String? ttsProvider;
  final bool showReasoning;
  final bool devMode;

  SessionSettings copyWith({
    String? llmBaseUrl,
    String? llmModel,
    String? ttsBaseUrl,
    String? ttsVoice,
    String? ttsProvider,
    bool? showReasoning,
    bool? devMode,
  }) {
    return SessionSettings(
      llmBaseUrl: llmBaseUrl ?? this.llmBaseUrl,
      llmModel: llmModel ?? this.llmModel,
      ttsBaseUrl: ttsBaseUrl ?? this.ttsBaseUrl,
      ttsVoice: ttsVoice ?? this.ttsVoice,
      ttsProvider: ttsProvider ?? this.ttsProvider,
      showReasoning: showReasoning ?? this.showReasoning,
      devMode: devMode ?? this.devMode,
    );
  }
}

/// 会话窗口状态：一次连一条宿主。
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
  String get _origin => 'http://127.0.0.1:$port';
  late final http.Client _apiClient = _SessionApiClient(_client, _origin);
  late final ModelsApi models = ModelsApi(base: _origin, client: _apiClient);
  late final EnvApi credentials = EnvApi(base: _origin, client: _apiClient);
  late final ApiClient settingsApi = ApiClient(
    base: _origin,
    client: _apiClient,
  );
  late final ModsApi modsApi = ModsApi(base: _origin, client: _apiClient);

  ChatLine? _pendingUser;
  String? _pendingSessionId;
  int? _pendingEpoch;
  bool _pendingNewSession = false;
  SessionHistoryFile? _historyFile;
  bool _historyUpdating = false;
  ChatSessionStore _sessions = ChatSessionStore.empty();
  String? _historyNotice;
  final List<void Function(ChatSessionStore)> _unsavedHistory = [];

  /// 诊断路径的记录（--out 用），产品路径不依赖它。
  final List<String> calls = <String>[];

  /// 已完成的对话历史（诊断 say 的回填上下文用）。
  final List<SessionTurn> history = <SessionTurn>[];

  /// 产品 UI 的消息列表。
  final List<ChatLine> lines = <ChatLine>[];

  final List<void Function()> _listeners = <void Function()>[];

  void addListener(void Function() listener) => _listeners.add(listener);

  void removeListener(void Function() listener) => _listeners.remove(listener);

  void _notify() {
    for (final void Function() listener in List<void Function()>.of(
      _listeners,
    )) {
      listener();
    }
  }

  /// 当前一轮流式正文（按句追加）。
  String assistant = '';
  String reasoning = '';
  int? textSeq;
  int? audioSeq;
  bool settingSaved = false;

  /// 事件流是否连着（产品 UI 的连接状态）。
  bool connected = false;

  /// 是否有一轮在飞（发送后到 turn_state 收口）。
  bool busy = false;

  /// 本轮是否已经收口 / 是否失败。
  bool turnDone = false;
  bool turnFailed = false;

  /// 正文没有正常收尾（text_fallback）。
  bool incomplete = false;

  /// 最近一条链路错误（UI 直接显示）。
  String? errorText;

  /// 宿主现有设置（产品入口只读）。
  SessionSettings settings = const SessionSettings();

  WebSocket? _socket;
  Timer? _reconnect;
  bool _closed = false;
  bool _reconnectNotice = false;

  bool get petEnabled => calls.any((String path) => path.contains('desk-pet'));

  Map<String, String> get _headers => <String, String>{
    'content-type': 'application/json',
    'origin': 'http://127.0.0.1:$port',
  };

  // ------------------------------------------------------------ 设置

  /// 读宿主现有设置。失败不改默认值、不抛（产品入口不因读设置失败而崩）。
  Future<bool> loadSettings() async {
    calls.add('/api/v1/settings');
    try {
      final http.Response read = await _client.get(
        Uri.parse('http://127.0.0.1:$port/api/v1/settings'),
        headers: <String, String>{'origin': 'http://127.0.0.1:$port'},
      );
      if (read.statusCode != 200) {
        return false;
      }
      final Object? decoded = jsonDecode(utf8.decode(read.bodyBytes));
      if (decoded is! Map) {
        return false;
      }
      // GET /api/v1/settings 把设置对象直接放根上；PATCH 的回执才包一层
      // settings。两种都接受（旧/新宿主都能读）。
      final Map<dynamic, dynamic> root = decoded;
      final Object? nested = root['settings'];
      final Map<dynamic, dynamic> raw = nested is Map ? nested : root;
      final Map<String, dynamic> body = Map<String, dynamic>.from(raw);
      final Map<String, dynamic> llm = _map(body['llm']);
      final Map<String, dynamic> tts = _map(body['tts']);
      settings = SessionSettings(
        llmBaseUrl: _str(llm['base_url']),
        llmModel: _str(llm['model']),
        ttsBaseUrl: _str(tts['base_url']),
        ttsVoice: _str(tts['voice']),
        ttsProvider: tts['provider'] as String?,
        showReasoning: llm['show_reasoning'] == true,
        devMode: body['dev_mode'] == true,
      );
      _notify();
      return true;
    } catch (_) {
      return false;
    }
  }

  /// 用户显式保存设置。失败抛 [HttpException]，UI 显示原因。
  Future<void> saveSettings(SessionSettings next) async {
    calls.add('/api/v1/settings');
    final http.Response saved = await _client.patch(
      Uri.parse('http://127.0.0.1:$port/api/v1/settings'),
      headers: _headers,
      body: jsonEncode(<String, Object>{
        'dev_mode': next.devMode,
        'llm': <String, Object>{
          'base_url': next.llmBaseUrl,
          'model': next.llmModel,
          if (next.showReasoning != settings.showReasoning)
            'show_reasoning': next.showReasoning,
        },
        'tts': <String, String>{
          'base_url': next.ttsBaseUrl,
          'voice': next.ttsVoice,
          if (next.ttsProvider case final String provider) 'provider': provider,
        },
      }),
    );
    if (saved.statusCode != 200) {
      throw HttpException('保存设置失败 ${saved.statusCode}');
    }
    settings = next;
    settingSaved = true;
    _notify();
  }

  /// 诊断路径的自动保存：写 dev_mode + 注入的 llm/tts 端点（--llm/--tts）。
  Future<void> saveSetting() async {
    final Map<String, Object> body = <String, Object>{'dev_mode': true};
    final String? llm = llmBase;
    final String? tts = ttsBase;
    if (llm != null) {
      body['llm'] = <String, String>{'base_url': llm, 'model': 'session-model'};
    }
    if (tts != null) {
      body['tts'] = <String, String>{
        'base_url': tts,
        'voice': 'alloy',
        'provider': kTtsProviderOpenAi,
      };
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
    settingSaved =
        read.statusCode == 200 && read.body.contains('"dev_mode":true');
    _notify();
    if (!settingSaved) {
      throw HttpException('设置没有写上 ${read.statusCode}');
    }
    await loadSettings();
  }

  // ------------------------------------------------------------ 事件流

  Future<void> connectEvents() async {
    _closed = false;
    await _connectOnce();
  }

  Future<void> _connectOnce() async {
    if (_closed) {
      return;
    }
    calls.add('/ws/runtime');
    try {
      _socket = await WebSocket.connect(
        'ws://127.0.0.1:$port/ws/runtime',
        headers: <String, dynamic>{'Origin': 'http://127.0.0.1:$port'},
      );
    } catch (_) {
      _scheduleReconnect();
      return;
    }
    if (_closed) {
      await _socket?.close();
      return;
    }
    connected = true;
    if (_historyFile != null && sessions.activeId != null) {
      unawaited(settingsApi.setActiveSession(sessions.activeId));
    }
    if (_reconnectNotice) {
      _reconnectNotice = false;
      errorText = null;
    }
    _notify();
    _socket!.listen(
      (Object? data) {
        if (data is String) {
          takeFrame(data);
        }
      },
      onDone: _onSocketGone,
      onError: (Object error) => _onSocketGone(),
    );
  }

  void _onSocketGone() {
    if (_closed) {
      connected = false;
      _notify();
      return;
    }
    connected = false;
    _reconnectNotice = true;
    errorText = '事件流已断开，正在重连…';
    _notify();
    _scheduleReconnect();
  }

  void _scheduleReconnect() {
    if (_closed) {
      return;
    }
    _reconnect ??= Timer(const Duration(seconds: 2), () {
      _reconnect = null;
      unawaited(_connectOnce());
    });
  }

  /// 解析宿主事件帧（type + data；typed 帧本体在 data）。
  void takeFrame(String raw) {
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } catch (_) {
      return;
    }
    if (decoded is! Map) {
      return;
    }
    final Map<String, dynamic> frame = Map<String, dynamic>.from(decoded);
    final Object? type = frame['type'];
    final Object? data = frame['data'];
    if (data is! Map) {
      return;
    }
    final Map<String, dynamic> payload = Map<String, dynamic>.from(data);
    final Object? seq = payload['sentence_seq'];
    final Object? epoch = payload['epoch'];
    if (_historyFile != null && epoch is int) {
      if (type == 'user_line') {
        if (_pendingUser?.text == payload['text'] &&
            _pendingSessionId == payload['session_id']) {
          _pendingEpoch = epoch;
        }
        return;
      }
      // All native windows share /ws/runtime. Only accept frames anchored
      // by the user_line for the turn this window submitted.
      if (_pendingUser == null || _pendingEpoch != epoch) return;
    }
    switch (type) {
      case 'text_delta':
        if (seq is int) {
          textSeq = seq;
          final String? text = payload['text'] as String?;
          if (text != null && text.isNotEmpty) {
            assistant += text;
          }
        }
        if (payload['completed'] is bool) {
          turnDone = true;
          turnFailed = payload['completed'] != true;
          busy = !turnDone;
        }
        break;
      case 'reasoning_delta':
        if (settings.showReasoning) {
          final String delta = _str(payload['text']);
          if (delta.isNotEmpty) reasoning += delta;
        }
        break;
      case 'text_fallback':
        final String? text = payload['text'] as String?;
        if (text != null) {
          assistant = text;
          incomplete = true;
        }
        turnDone = true;
        turnFailed = true;
        busy = false;
        break;
      case 'audio':
        if (seq is int) {
          audioSeq = seq;
        }
        break;
      case 'turn_state':
        final String status = _str(payload['status']);
        if (status == 'completed' || status == 'failed') {
          turnDone = true;
          turnFailed = status == 'failed';
          busy = false;
        }
        break;
      case 'error':
        final String message = _str(payload['message']);
        final String code = _str(payload['code']);
        errorText = code.isEmpty ? message : '$code：$message';
        turnDone = true;
        turnFailed = true;
        busy = false;
        break;
      default:
        break;
    }
    _notify();
  }

  // ------------------------------------------------------------ 回合

  /// 产品入口：发一句并开始接收流式正文。网络失败不抛，写进 [errorText]。
  Future<bool> send(String text) async {
    final String trimmed = text.trim();
    if (trimmed.isEmpty || busy || _historyUpdating || _pendingUser != null) {
      return false;
    }
    errorText = null;
    incomplete = false;
    assistant = '';
    reasoning = '';
    textSeq = null;
    audioSeq = null;
    turnDone = false;
    turnFailed = false;
    busy = true;
    final ChatLine line = ChatLine(role: 'user', text: trimmed);
    _pendingUser = line;
    _pendingNewSession = sessions.active == null;
    _pendingSessionId = sessions.ensureActive().id;
    _pendingEpoch = null;
    lines.add(line);
    _notify();
    calls.add('/api/v1/chat');
    try {
      final http.Response response = await _client
          .post(
            Uri.parse('$_origin/api/v1/chat'),
            headers: _headers,
            body: jsonEncode(<String, Object>{
              'text': trimmed,
              'session_id': _pendingSessionId!,
              'history': history
                  .map((SessionTurn turn) => turn.toJson())
                  .toList(),
            }),
          )
          .timeout(const Duration(seconds: 15));
      Map<String, dynamic> result = <String, dynamic>{};
      try {
        result = _map(jsonDecode(utf8.decode(response.bodyBytes)));
      } on FormatException {
        // Preserve the HTTP status even if the host returned a non-JSON error.
      }
      if (response.statusCode == 200 && result['accepted'] == true) {
        return true;
      }
      final Map<String, dynamic> problem = _map(result['error']);
      final String detail = _str(problem['message']);
      errorText = detail.isEmpty
          ? '对话没有受理（HTTP ${response.statusCode}）'
          : detail;
    } catch (error) {
      errorText = '发送失败：$error';
    }
    lines.remove(line);
    if (_pendingSessionId case final String id when _pendingNewSession) {
      sessions.delete(id);
    }
    _pendingUser = null;
    _pendingSessionId = null;
    _pendingEpoch = null;
    _pendingNewSession = false;
    turnDone = true;
    turnFailed = true;
    busy = false;
    _notify();
    return false;
  }

  Future<void> stopTurn() async {
    calls.add('/api/v1/chat/stop');
    final http.Response stopped = await _client
        .post(Uri.parse('$_origin/api/v1/chat/stop'), headers: _headers)
        .timeout(const Duration(seconds: 5));
    if (stopped.statusCode != 200) {
      throw HttpException('停止失败 ${stopped.statusCode}');
    }
    turnDone = true;
    turnFailed = true;
    busy = false;
    incomplete = assistant.isNotEmpty;
    _notify();
  }

  /// 等这一轮收口（turn_state / 完成锚点 / error）。
  Future<bool> waitForTurn(Duration timeout) async {
    final DateTime deadline = DateTime.now().add(timeout);
    while (DateTime.now().isBefore(deadline)) {
      if (turnDone) {
        await _finalizeTurn();
        return !turnFailed;
      }
      await Future<void>.delayed(_sessionPollInterval);
    }
    errorText = '没有在时限内收到完整回复';
    turnFailed = true;
    await _finalizeTurn();
    return false;
  }

  Future<void> _finalizeTurn() async {
    final ChatLine? user = _pendingUser;
    final ChatSession? localSession = sessions.active;
    final bool newSession = _pendingNewSession;
    final bool failed = turnFailed || assistant.isEmpty;
    final String answer = assistant;
    final String thoughts = capPersistedReasoning(reasoning);
    assistant = '';
    reasoning = '';
    _pendingUser = null;
    _pendingSessionId = null;
    _pendingEpoch = null;
    _pendingNewSession = false;
    busy = false;
    incomplete = false;
    if (user == null || localSession == null) {
      _notify();
      return;
    }

    await _editHistory((ChatSessionStore store) {
      if (store.activeId != localSession.id && !store.select(localSession.id)) {
        // A locally created conversation has no disk counterpart yet.
        if (!newSession) return;
        store.sessions.add(
          ChatSession(
            id: localSession.id,
            title: localSession.title,
            createdAt: localSession.createdAt,
            updatedAt: localSession.updatedAt,
          ),
        );
        store.activeId = localSession.id;
      }

      store.append(
        ChatMessage(role: ChatRole.user, text: user.text, failed: failed),
      );
      if (answer.isNotEmpty || thoughts.isNotEmpty) {
        store.append(
          ChatMessage(
            role: ChatRole.assistant,
            text: answer,
            reasoning: thoughts,
            failed: failed,
            unfinished: failed && answer.isNotEmpty,
          ),
        );
      }
    }, preserveInMemory: true);
  }

  /// 诊断路径：发一句（抛错），保留给 --say 与既有集成测试。
  Future<void> say(String text) async {
    assistant = '';
    reasoning = '';
    textSeq = null;
    audioSeq = null;
    turnDone = false;
    turnFailed = false;
    busy = true;
    calls.add('/api/v1/chat');
    final http.Response response = await _client.post(
      Uri.parse('http://127.0.0.1:$port/api/v1/chat'),
      headers: _headers,
      body: jsonEncode(<String, Object>{
        'text': text,
        'history': history.map((SessionTurn turn) => turn.toJson()).toList(),
      }),
    );
    if (response.statusCode != 200 ||
        !response.body.contains('"accepted":true')) {
      throw HttpException('对话没有受理 ${response.statusCode} ${response.body}');
    }
    history.add(SessionTurn(role: 'user', text: text));
  }

  /// 诊断路径：等到同一句的口型和句子都到（既有测试与 --say 用）。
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
      await Future<void>.delayed(_sessionPollInterval);
    }
    throw HttpException('没有在时限内收到同一句的口型和句子');
  }

  /// 只读渲染诊断（动作预设应用/撤销状态）。失败返回 null，UI 不报错。
  Future<Map<String, dynamic>?> fetchRenderState() async {
    try {
      final http.Response response = await _client
          .get(Uri.parse('http://127.0.0.1:$port/api/v1/render/state'))
          .timeout(const Duration(seconds: 2));
      if (response.statusCode != 200) {
        return null;
      }
      final Object? decoded = jsonDecode(response.body);
      if (decoded is! Map) {
        return null;
      }
      return Map<String, dynamic>.from(decoded);
    } catch (_) {
      return null;
    }
  }

  Future<void> close() async {
    _closed = true;
    _reconnect?.cancel();
    _reconnect = null;
    await _socket?.close();
    _client.close();
  }

  static Map<String, dynamic> _map(Object? raw) {
    if (raw is Map) {
      return Map<String, dynamic>.from(raw);
    }
    return <String, dynamic>{};
  }

  static String _str(Object? raw) {
    return raw is String ? raw : '';
  }
}

/// The existing API clients use the same loopback Origin as the session.
class _SessionApiClient extends http.BaseClient {
  _SessionApiClient(this.client, this.origin);

  final http.Client client;
  final String origin;

  @override
  Future<http.StreamedResponse> send(http.BaseRequest request) {
    request.headers['origin'] = origin;
    return client.send(request);
  }
}

/// 诊断 say 的历史项（与既有测试同形）。
class SessionTurn {
  const SessionTurn({required this.role, required this.text});

  final String role;
  final String text;

  Map<String, String> toJson() => <String, String>{'role': role, 'text': text};
}
