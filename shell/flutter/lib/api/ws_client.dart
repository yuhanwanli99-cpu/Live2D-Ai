import 'dart:async';
import 'dart:io';

import 'ws_frame.dart';
import 'ws_liveness.dart';
import 'ws_status.dart';

export 'ws_frame.dart';
export 'ws_liveness.dart';
export 'ws_status.dart';

/// 接收本地宿主事件，断线后自动重连。
class WsClient {
  WsClient({String? url, this.origin})
    : url = url ?? 'ws://127.0.0.1:18080/ws/state';

  final String url;
  final String? origin;
  final _events = StreamController<WsEvent>.broadcast();
  final _statuses = StreamController<WsStatus>.broadcast();
  WebSocket? _socket;
  Timer? _retry;
  Timer? _watchdog;
  DateTime? _lastFrame;
  int _attempt = 0;
  bool _disposed = false;
  WsStatus _status = WsStatus.idle;

  Stream<WsEvent> get events => _events.stream;
  Stream<WsStatus> get statuses => _statuses.stream;
  WsStatus get status => _status;

  void connect() => unawaited(_open());

  Future<void> _open() async {
    if (_disposed || _socket != null || _status == WsStatus.connecting) return;
    _retry?.cancel();
    _report(WsStatus.connecting);
    try {
      final uri = Uri.parse(url);
      final socket = await WebSocket.connect(
        url,
        headers: {'Origin': origin ?? uri.replace(scheme: 'http').origin},
      ).timeout(const Duration(seconds: 5));
      if (_disposed) {
        await socket.close();
        return;
      }
      _socket = socket;
      _attempt = 0;
      _lastFrame = DateTime.now();
      _report(WsStatus.connected);
      socket.listen(
        (data) {
          if (!identical(_socket, socket)) return;
          _lastFrame = DateTime.now();
          final event = data is String ? parseWsFrame(data) : null;
          if (event == null) return;
          _events.add(event);
          if (event case RuntimeStatusEvent(event: 'shutdown_ready')) {
            _disconnect(socket);
          }
        },
        onDone: () => _disconnect(socket),
        onError: (Object _) => _disconnect(socket),
      );
      _watchdog = Timer.periodic(const Duration(seconds: 5), (_) {
        if (heartbeatLiveness(
              lastHeartbeatAt: _lastFrame,
              now: DateTime.now(),
            ) !=
            HeartbeatLiveness.online) {
          _disconnect(socket);
        }
      });
    } catch (_) {
      _scheduleRetry();
    }
  }

  void ensureConnected() {
    final socket = _socket;
    if (socket != null) {
      if (isChannelTrustworthy(
        readyState: socket.readyState,
        liveness: heartbeatLiveness(
          lastHeartbeatAt: _lastFrame,
          now: DateTime.now(),
        ),
      ))
        return;
      _disconnect(socket);
    }
    _attempt = 0;
    connect();
  }

  void _disconnect(WebSocket socket) {
    if (!identical(_socket, socket)) return;
    _socket = null;
    _watchdog?.cancel();
    unawaited(socket.close());
    _scheduleRetry();
  }

  void _scheduleRetry() {
    if (_disposed) return;
    _report(WsStatus.disconnected);
    _retry?.cancel();
    _retry = Timer(backoffForAttempt(_attempt++), connect);
  }

  void _report(WsStatus status) {
    _status = status;
    _statuses.add(status);
  }

  void dispose() {
    if (_disposed) return;
    _disposed = true;
    _retry?.cancel();
    _watchdog?.cancel();
    final socket = _socket;
    _socket = null;
    unawaited(socket?.close());
    _report(WsStatus.closed);
    unawaited(_events.close());
    unawaited(_statuses.close());
  }
}
