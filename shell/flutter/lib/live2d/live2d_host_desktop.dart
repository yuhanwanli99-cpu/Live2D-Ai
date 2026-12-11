/// Windows 舞台从共享内存读取像素，通过原生纹理呈现。
/// WebSocket 提供共享内存名称，并继续传递模型状态和动作消息。
///
/// # 为什么单独一个文件
///
/// Web 走 `/render` iframe（见 `live2d_host_web.dart`），桌面没有 DOM/iframe；
/// 桌面端由宿主把渲染结果以**二进制 WebSocket 帧**推过来。本文件只在
/// `dart:io` 平台被条件导入（见 `live2d_stage.dart` 的三路条件导入），
/// web 构建一行都不会编到；其它平台仍用 `live2d_host_stub.dart`。
///
/// # 帧协议 v1（Flutter 侧第一定义；宿主侧实现以此为准）
///
/// ```text
/// 连接：ws://127.0.0.1:<port>/ws/render
/// 消息：二进制，帧头 + RGBA 像素（逐行紧排，无行填充）
///
/// 帧头（20 字节，小端）：
///   0..3   magic  'L2DR'（0x4C 0x32 0x44 0x52）
///   4..7   uint32 LE width
///   8..11  uint32 LE height
///   12..15 uint32 LE seq（帧序号，从 1 开始递增；旧帧/乱序帧会被丢弃）
///   16..19 保留，必须为 0
/// 像素：width * height * 4 字节，RGBA8888
/// ```
///
/// **算术歧义的处理**：任务书标题写"16 字节头"，但字段清单是
/// 4+4+4+4+4 = 20 字节。本实现以**字段清单**的 20 字节为规范，同时兼容
/// 16 字节头（没有保留字段，seq 仍在 12..15）：解析时用
/// `头长 = 消息长度 - width*height*4` 反推，两种都接受。宿主侧按 20 字节实现即可。
///
/// # 双向文本 JSON 通道（C7）
///
/// 同一条 WS 连接上**按消息类型分流**：
/// - **二进制** = 帧（上面的协议）；
/// - **文本** = JSON 协议 v1（与 web iframe `postMessage` 的载荷**同构**）：
///   宿主 → Flutter 是 `ready` / `loaded` / `fps` / ack 等；Flutter → 宿主是
///   `sync` / `mouth` / `preset` / `stage-bg` / `destroy` 等。
///
/// 连接成功后创建 [DesktopTextTransport] 并**回调一次** `onTransport`
/// （重连成功会换新实例再回调一次，旧实例的 `events` 已在断线时结束）；
/// 舞台据此挂上 `Live2DBridge`，收到 `ready` 后进入 ready 态。
///
/// # 连接口径
///
/// 端口取会话入口注入的 `LIVE2D_AI_PORT`；没有该变量时（普通桌面启动、
/// `flutter test`）**不发起任何网络连接**，只显示未连接占位——测试与开发机
/// 不会被意外连到本机真宿主。断线后按 [DesktopFrameLink.reconnectDelay] 重连，
/// 状态通过 [DesktopRenderState] 暴露，不崩。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../api/local_host_client.dart';
import '../design/tokens.dart';
import '../ui/theme.dart';
import 'live2d_transport.dart';
import 'stage_render_diagnostics.dart';

final Set<Future<void>> _pendingStageOperations = {};

void _trackStageOperation(Future<void> operation) {
  _pendingStageOperations.add(operation);
  unawaited(
    operation.then<void>(
      (_) => _pendingStageOperations.remove(operation),
      onError: (Object error, StackTrace stack) {
        _pendingStageOperations.remove(operation);
        debugPrint('释放主舞台资源失败：$error');
      },
    ),
  );
}

/// 调用方先卸载舞台，再等待帧流及原生纹理停止。
Future<void> waitForDesktopStageStopped() async {
  while (_pendingStageOperations.isNotEmpty) {
    await Future.wait(_pendingStageOperations.toList());
  }
}

/// 新挂载的窗口要读到原生纹理首帧，才算从桌宠接管成功。
Future<void> waitForDesktopStageStarted() async {
  final elapsed = Stopwatch()..start();
  while (elapsed.elapsed < const Duration(seconds: 8)) {
    final diagnostics = stageRenderDiagnostics.value;
    final pixelCount =
        (diagnostics?.read('width') ?? 0) * (diagnostics?.read('height') ?? 0);
    if (pixelCount > 0) return;
    await Future<void>.delayed(const Duration(milliseconds: 100));
  }
  throw StateError('主窗口尚未收到模型画面');
}

/// 桌面端现在**支持**渲染面（只不过协议从 iframe postMessage 换成二进制帧）。
const bool live2dHostSupported = true;

/// 帧通道路径（与宿主约定）。
const String desktopFramePath = '/ws/render';

/// 规范帧头长度（字段清单版本：magic + width + height + seq + reserved）。
const int desktopFrameHeaderBytes = 20;

/// 兼容的旧口径帧头长度（任务书"16 字节头"：没有 reserved）。
const int desktopFrameHeaderBytesCompat = 16;

/// 帧头 magic：ASCII `L2DR`。
const List<int> desktopFrameMagic = <int>[0x4C, 0x32, 0x44, 0x52];

/// 断线后的重连间隔。
const Duration desktopFrameReconnectDelay = Duration(milliseconds: 1200);

/// 单帧最大像素字节数（防畸形头把内存打爆：8192 * 8192 * 4）。
const int desktopFrameMaxPixelBytes = 8192 * 8192 * 4;

/// 连接状态。
enum DesktopRenderConnection { idle, connecting, connected, offline }

/// 连接/帧状态的不可变快照（UI 只读这个）。
@immutable
class DesktopRenderState {
  const DesktopRenderState({
    this.connection = DesktopRenderConnection.idle,
    this.frames = 0,
    this.seq,
    this.image,
    this.error,
  });

  final DesktopRenderConnection connection;

  /// 已解出并呈现过的帧数。
  final int frames;

  /// 最近一帧的序号。
  final int? seq;

  /// 最近一帧解码后的图像；持有者负责 dispose（只在本类内部替换）。
  final ui.Image? image;

  final String? error;

  bool get connected => connection == DesktopRenderConnection.connected;

  bool get hasFrame => image != null;

  int? get width => image?.width;

  int? get height => image?.height;
}

/// 解析后的一帧 RGBA 图。
@immutable
class DesktopFrame {
  const DesktopFrame({
    required this.width,
    required this.height,
    required this.seq,
    required this.rgba,
  });

  final int width;
  final int height;
  final int seq;
  final Uint8List rgba;

  /// 从一条二进制消息解析；非法（短包 / magic 不符 / 尺寸为 0 / 长度对不上 /
  /// 保留字段非 0 / 超上限）返回 null，调用方只记错误不崩。
  static DesktopFrame? tryParse(Uint8List message) {
    if (message.length < desktopFrameHeaderBytesCompat) return null;
    for (int i = 0; i < desktopFrameMagic.length; i++) {
      if (message[i] != desktopFrameMagic[i]) return null;
    }
    final ByteData head = ByteData.sublistView(
      message,
      0,
      desktopFrameHeaderBytesCompat,
    );
    final int width = head.getUint32(4, Endian.little);
    final int height = head.getUint32(8, Endian.little);
    final int seq = head.getUint32(12, Endian.little);
    if (width == 0 || height == 0) return null;
    final int pixelBytes = width * height * 4;
    if (pixelBytes > desktopFrameMaxPixelBytes) return null;
    final int headerBytes = message.length - pixelBytes;
    if (headerBytes != desktopFrameHeaderBytesCompat &&
        headerBytes != desktopFrameHeaderBytes) {
      return null;
    }
    if (headerBytes == desktopFrameHeaderBytes) {
      final ByteData reserved = ByteData.sublistView(message, 16, 20);
      if (reserved.getUint32(0, Endian.little) != 0) return null;
    }
    return DesktopFrame(
      width: width,
      height: height,
      seq: seq,
      rgba: Uint8List.sublistView(message, headerBytes),
    );
  }
}

/// 从环境变量解析帧通道端口；解析不出返回 null（= 不连）。
int? resolveDesktopRenderPort(Map<String, String> env) {
  final int? port = int.tryParse(env['LIVE2D_AI_PORT'] ?? '');
  if (port == null || port <= 0 || port > 65535) return null;
  return port;
}

/// 帧通道连接：负责连接、解析、解码成 [ui.Image]、断线重连与状态暴露。
///
/// 不依赖 Flutter 的 widget 层，可单测；解码用 `ui.decodeImageFromPixels`。
class DesktopFrameLink {
  DesktopFrameLink({
    required this.uri,
    this.autoReconnect = true,
    this.reconnectDelay = desktopFrameReconnectDelay,
    this.connectTimeout = const Duration(seconds: 4),
    this.onTransport,
    this.measurePresentedFps = false,
    this.onSurface,
    this.onNativeTransportEvent,
  });

  /// 帧通道地址，例如 `ws://127.0.0.1:18080/ws/render`。
  final Uri uri;

  final bool autoReconnect;
  final Duration reconnectDelay;
  final Duration connectTimeout;

  /// Native product windows report their own paint rate rather than the
  /// renderer's frame generation rate.
  final bool measurePresentedFps;
  final void Function(String name)? onSurface;
  final void Function(String type)? onNativeTransportEvent;

  /// 连接成功后回调一次（每次重连成功都会带**新的** transport 再回调一次）。
  final void Function(Live2DTransport transport)? onTransport;

  /// 当前状态（UI 用 [ValueListenableBuilder] 订阅）。
  final ValueNotifier<DesktopRenderState> state =
      ValueNotifier<DesktopRenderState>(const DesktopRenderState());

  WebSocket? _socket;
  Socket? _frameConnection;
  Timer? _retry;
  bool _disposed = false;
  bool _connecting = false;
  int _frameGeneration = 0;
  bool _decoding = false;
  DesktopFrame? _pendingFrame;
  final Stopwatch _presentWindow = Stopwatch();
  int _presentCount = 0;
  int? _lastPresentedSeq;
  DesktopTextTransport? _transport;

  bool get disposed => _disposed;

  /// 当前文本 JSON 通道：连接成功后非空；断线后实例仍在但 `events` 已结束，
  /// 重连成功会换成新实例（旧实例不再复用）。
  DesktopTextTransport? get transport => _transport;

  /// 连接一次。重复调用安全（已连/连接中直接返回）。
  Future<void> connect() async {
    if (_disposed || _connecting || _socket != null) return;
    _connecting = true;
    final DesktopRenderState before = state.value;
    _emit(
      DesktopRenderState(
        connection: DesktopRenderConnection.connecting,
        frames: before.frames,
        seq: before.seq,
        image: before.image,
      ),
    );
    HttpClient? handshake;
    var completed = false;
    try {
      // 原生客户端与浏览器不同，默认不带 Origin；宿主 /ws/render 与
      // /ws/runtime 一样要求同源 loopback Origin，这里显式补上。
      final int hostPort = uri.port;
      final Map<String, dynamic> headers = <String, dynamic>{
        'Origin': 'http://127.0.0.1:$hostPort',
      };
      final client = handshake = HttpClient();
      client.findProxy = (_) => 'DIRECT';
      client.connectionFactory = (url, _, _) async {
        final task = await Socket.startConnect(url.host, url.port);
        return ConnectionTask.fromSocket(
          task.socket.then((socket) {
            if (_disposed || completed) {
              socket.destroy();
              throw StateError('帧通道连接已取消');
            }
            _frameConnection = socket;
            return socket;
          }),
          task.cancel,
        );
      };
      final WebSocket socket = await WebSocket.connect(
        uri.toString(),
        headers: headers,
        customClient: client,
      ).timeout(connectTimeout);
      if (_disposed) {
        _closeFrameConnection();
        return;
      }
      _socket = socket;
      _retry?.cancel();
      _retry = null;
      socket.listen(
        _onMessage,
        onError: (Object error) {
          _onClosed('帧通道错误：$error');
        },
        onDone: () {
          _onClosed('帧通道已断开');
        },
        cancelOnError: false,
      );
      // 文本 JSON 通道就绪：创建 transport 并回调一次（舞台据此挂桥）。
      final DesktopTextTransport transport = DesktopTextTransport(
        Uri.http('127.0.0.1:$hostPort'),
      );
      _transport = transport;
      onTransport?.call(transport);
      onNativeTransportEvent?.call('connected');
      final DesktopRenderState current = state.value;
      _emit(
        DesktopRenderState(
          connection: DesktopRenderConnection.connected,
          frames: current.frames,
        ),
      );
      _retire(current.image);
    } catch (error) {
      _onClosed('帧通道连接失败：$error');
    } finally {
      completed = true;
      // Upgrade 后的 socket 已脱离 HTTP 客户端，帧流单独持有。
      handshake?.close(force: true);
      _connecting = false;
    }
  }

  String? _loadedBeforePaint;
  int? _lastNativeFps;

  void _onMessage(Object? data) {
    if (_disposed) return;
    if (data is String) {
      // 文本 = JSON 协议 v1（与 web iframe postMessage 载荷同构）。
      try {
        final Object? message = jsonDecode(data);
        if (message is Map) {
          if (onSurface != null && message['type'] == 'surface') {
            final name = message['name'];
            if (name is String) onSurface!(name);
            return;
          }
          if (measurePresentedFps && message['type'] == 'fps') return;
          if (measurePresentedFps && message['type'] == 'loaded') {
            _loadedBeforePaint = data;
            onNativeTransportEvent?.call('loaded');
            return;
          }
          if (const <String>{
            'loading',
            'no-model',
            'model-missing',
            'error',
          }.contains(message['type'])) {
            onNativeTransportEvent?.call(message['type'] as String);
            _clearFrame();
          }
        }
      } on FormatException {
        // The bridge handles malformed text messages.
      }
      _transport?.addFromHost(data);
      return;
    }
    if (onSurface != null) return;
    final Uint8List? bytes = _asBytes(data);
    if (bytes == null) {
      _emitError('帧通道收到既非文本也非二进制的消息');
      return;
    }
    final DesktopFrame? frame = DesktopFrame.tryParse(bytes);
    if (frame == null) {
      _emitError('帧头非法（magic / 尺寸 / 长度 / 保留字段）');
      return;
    }
    final DesktopRenderState current = state.value;
    final int? lastSeq = current.seq;
    if (lastSeq != null && frame.seq <= lastSeq) {
      // 乱序/重复的旧帧：丢弃，不倒退序号也不重复呈现。
      return;
    }
    if (_decoding) {
      if (frame.seq > (_pendingFrame?.seq ?? -1)) {
        _pendingFrame = frame;
      }
      return;
    }
    _decodeFrame(frame);
  }

  void _decodeFrame(DesktopFrame frame) {
    _decoding = true;
    final int generation = _frameGeneration;
    ui.decodeImageFromPixels(
      frame.rgba,
      frame.width,
      frame.height,
      ui.PixelFormat.rgba8888,
      (ui.Image image) {
        _decoding = false;
        _onImage(frame.seq, generation, image);
        final DesktopFrame? pending = _pendingFrame;
        _pendingFrame = null;
        if (!_disposed &&
            pending != null &&
            pending.seq > (state.value.seq ?? -1)) {
          _decodeFrame(pending);
        }
      },
      rowBytes: frame.width * 4,
    );
  }

  void _onImage(int seq, int generation, ui.Image image) {
    if (_disposed || generation != _frameGeneration) {
      image.dispose();
      return;
    }
    final DesktopRenderState current = state.value;
    // 解码是异步回调：期间可能已有更新的帧，旧解码结果直接丢掉。
    final int? lastSeq = current.seq;
    if (lastSeq != null && seq <= lastSeq) {
      image.dispose();
      return;
    }
    final ui.Image? old = current.image;
    _emit(
      DesktopRenderState(
        connection: DesktopRenderConnection.connected,
        frames: current.frames + 1,
        seq: seq,
        image: image,
      ),
    );
    _retire(old);
  }

  void _emitError(String message) {
    final DesktopRenderState current = state.value;
    _emit(
      DesktopRenderState(
        connection: current.connection,
        frames: current.frames,
        seq: current.seq,
        image: current.image,
        error: message,
      ),
    );
  }

  /// Count a new frame once after Flutter has completed drawing that image.
  void reportPresented(DesktopRenderState rendered) {
    if (_disposed || !measurePresentedFps || !state.value.connected) return;
    final int? seq = rendered.seq;
    if (seq == null ||
        seq == _lastPresentedSeq ||
        !identical(rendered.image, state.value.image)) {
      return;
    }
    final loaded = _loadedBeforePaint;
    _loadedBeforePaint = null;
    if (loaded != null) _transport?.addFromHost(loaded);
    if (!_presentWindow.isRunning) _presentWindow.start();
    _lastPresentedSeq = seq;
    _presentCount++;
    final int elapsed = _presentWindow.elapsedMicroseconds;
    if (elapsed >= Duration.microsecondsPerSecond) {
      final int fps = (_presentCount * Duration.microsecondsPerSecond / elapsed)
          .round();
      _transport?.addFromHost(
        jsonEncode(<String, Object>{'type': 'fps', 'fps': fps}),
      );
      _presentCount = 0;
      _presentWindow.reset();
    }
  }

  void reportNativeFrame(int modelGeneration, int fps) {
    if (_disposed || !state.value.connected) return;
    final loaded = _loadedBeforePaint;
    if (loaded != null) {
      final event = jsonDecode(loaded) as Map<String, dynamic>;
      if (event['modelGeneration'] == modelGeneration) {
        _loadedBeforePaint = null;
        _transport?.addFromHost(loaded);
      }
    }
    if (_lastNativeFps != fps) {
      _lastNativeFps = fps;
      _transport?.addFromHost(jsonEncode({'type': 'fps', 'fps': fps}));
    }
  }

  void _resetFrameGeneration() {
    _frameGeneration++;
    _loadedBeforePaint = null;
    _lastNativeFps = null;
    _pendingFrame = null;
    _presentCount = 0;
    _lastPresentedSeq = null;
    _presentWindow
      ..stop()
      ..reset();
  }

  void _clearFrame() {
    _resetFrameGeneration();
    if (measurePresentedFps) _transport?.addFromHost('{"type":"fps","fps":0}');
    final DesktopRenderState current = state.value;
    _emit(
      DesktopRenderState(
        connection: current.connection,
        frames: current.frames,
      ),
    );
    _retire(current.image);
  }

  void _onClosed(String? error) {
    _closeFrameConnection();
    // 断线：transport 实例保留，但 events 结束（与 iframe 断开同语义）。
    _transport?.endEvents();
    if (_disposed) return;
    _resetFrameGeneration();
    onNativeTransportEvent?.call('offline');
    final DesktopRenderState current = state.value;
    _emit(
      DesktopRenderState(
        connection: DesktopRenderConnection.offline,
        frames: current.frames,
        seq: current.seq,
        image: current.image,
        error: error ?? current.error,
      ),
    );
    if (autoReconnect) {
      _retry?.cancel();
      _retry = Timer(reconnectDelay, () {
        unawaited(connect());
      });
    }
  }

  void _emit(DesktopRenderState next) {
    if (_disposed) return;
    state.value = next;
  }

  /// 旧图在下一帧绘制后再 dispose：立刻 dispose 会让仍在挂载中的
  /// [RawImage] 画到已释放对象。
  void _retire(ui.Image? image) {
    if (image == null) return;
    WidgetsBinding.instance.addPostFrameCallback(
      (Duration _) => image.dispose(),
    );
  }

  /// 释放连接、重连定时器与最后一张图。
  Future<void> dispose() async {
    if (_disposed) return;
    _disposed = true;
    _resetFrameGeneration();
    _retry?.cancel();
    _retry = null;
    _closeFrameConnection();
    final ui.Image? image = state.value.image;
    final DesktopTextTransport? transport = _transport;
    _transport = null;
    transport?.endEvents();
    state.value = const DesktopRenderState(
      connection: DesktopRenderConnection.offline,
    );
    state.dispose();
    image?.dispose();
  }

  void _closeFrameConnection() {
    final connection = _frameConnection;
    _frameConnection = null;
    _socket = null;
    // 宿主帧流只写不读，无法收到 WebSocket 的 close 帧；
    // 关闭这条专用 TCP 连接才能让宿主稍后写入失败并撤销订阅。
    connection?.destroy();
  }
}

/// 同一 WS 上的文本 JSON 通道：桌面端 `Live2DTransport` 实现。
///
/// - `events`：宿主 → Flutter 的 JSON 字符串（`ready` / `loaded` / `fps` / ack…）；
/// - `send`：Flutter → 宿主，写成同一条 WS 的**文本帧**；
/// - `dispose` **只关自己的流，不关连接**——连接归 [DesktopFrameLink] 管，
///   断线重连复用同一份连接生命周期（重连后换新 transport 实例）。
class DesktopTextTransport implements Live2DTransport {
  DesktopTextTransport(this.base) : _client = LocalHostClient(base);

  final Uri base;
  final LocalHostClient _client;
  Future<void> _writes = Future<void>.value();
  final StreamController<String> _events = StreamController<String>.broadcast();
  bool _closed = false;

  bool get isClosed => _closed;

  @override
  Stream<String> get events => _events.stream;

  @override
  Future<void> send(String json) {
    final pending = _writes.then((_) => _send(json));
    _writes = pending.then<void>((_) {}, onError: (Object _) {});
    return pending;
  }

  Future<int?> readTargetFps() async {
    final response = await _client
        .get(base.resolve('/api/v1/render/state'))
        .timeout(const Duration(seconds: 2));
    if (response.statusCode != 200) return null;
    return (jsonDecode(response.body) as Map<String, dynamic>)['target_fps']
        as int?;
  }

  Future<void> _send(String raw) async {
    if (_closed) throw StateError('舞台连接已断开');
    final message = jsonDecode(raw) as Map<String, dynamic>;
    final payload = message['payload'] as Map<String, dynamic>? ?? {};
    const headers = {'Content-Type': 'application/json'};
    final command = message['type'];
    if (command == 'sync') {
      final patch = <String, dynamic>{
        for (final name in [
          'lipSync',
          'mouthSensitivity',
          'idleEnabled',
          'paused',
          'actionScales',
          'viewport_width',
          'viewport_height',
          'viewport_scale',
          'offset_x',
          'offset_y',
          'target_fps',
        ])
          if (payload.containsKey(name)) name: payload[name],
      };
      if (patch.isEmpty) return;
      final response = await _client
          .patch(
            base.resolve('/api/v1/render/control'),
            headers: headers,
            body: jsonEncode(patch),
          )
          .timeout(const Duration(seconds: 2));
      if (response.statusCode != 200) throw StateError('宿主未应用舞台设置');
    } else if (command == 'preset') {
      final source = payload['source'];
      if (source == 'director' ||
          (source is String && source.startsWith('baseline')))
        return;
      if (payload['id'] == 'none' && source != 'debug' && source != 'ui')
        return;
      final response = await _client
          .post(
            base.resolve('/api/v1/render/preview'),
            headers: headers,
            body: jsonEncode(payload),
          )
          .timeout(const Duration(seconds: 2));
      if (response.statusCode != 200) {
        final message = jsonDecode(response.body) as Map<String, dynamic>;
        addFromHost(
          jsonEncode({
            'type': 'preset-dropped',
            'payload': {
              'id': payload['id'],
              'reason': message['message'] ?? '动作未应用',
            },
          }),
        );
      }
    }
  }

  /// 宿主来的一条文本 JSON（由 [DesktopFrameLink] 分流进来）。
  void addFromHost(String json) {
    if (_closed || _events.isClosed) return;
    _events.add(json);
  }

  /// 连接断开：保留实例但 `events` 结束（与 iframe 断开的语义一致）。
  void endEvents() {
    if (_closed) return;
    _closed = true;
    _client.close();
    unawaited(_events.close());
  }

  @override
  Future<void> dispose() async {
    if (_closed) return;
    _closed = true;
    _client.close();
    await _events.close();
  }
}

/// 把二进制 WebSocket 数据转成字节；text 帧（String）返回 null。
Uint8List? _asBytes(Object? data) {
  if (data is Uint8List) return data;
  if (data is List<int>) return Uint8List.fromList(data);
  return null;
}

/// 条件导入的入口：桌面端的 `buildLive2DHost`。
///
/// 与 web/stub 同签名。连接成功后把文本 JSON 通道回调给 [onTransport]，
/// 舞台据此挂上 `Live2DBridge`（收到 `ready` 后进入 ready 态）；
/// 二进制帧仍由本组件自己解成 [RawImage]。[onError] 用于把通道错误接到舞台。
Widget buildLive2DHost({
  Key? key,
  int? desktopPort,
  double scale = 1,
  Offset offset = Offset.zero,
  int targetFps = 60,
  required void Function(Live2DTransport transport) onTransport,
  required void Function(String message) onError,
}) {
  return DesktopFrameSurface(
    key: key,
    port: desktopPort ?? resolveDesktopRenderPort(Platform.environment),
    scale: scale,
    offset: offset,
    targetFps: targetFps,
    showFrameDiagnostics: desktopPort == null,
    onTransport: onTransport,
    onError: onError,
  );
}

/// 桌面帧呈现面：RawImage + 连接状态角标。
///
/// [port] 为空（未在会话窗口里/测试）时不连接，只显示未连接占位；
/// [link] 供测试注入已连接好的通道（注入的 link 由调用方 dispose）。
class DesktopFrameSurface extends StatefulWidget {
  const DesktopFrameSurface({
    super.key,
    this.port,
    this.scale = 1,
    this.offset = Offset.zero,
    this.targetFps = 60,
    this.link,
    this.showFrameDiagnostics = true,
    this.onError,
    this.onTransport,
  });

  final int? port;
  final double scale;
  final Offset offset;
  final int targetFps;
  final DesktopFrameLink? link;
  final bool showFrameDiagnostics;
  final void Function(String message)? onError;

  /// 连接成功后的文本 JSON 通道回调（注入 [link] 时由调用方自己给 link 传）。
  final void Function(Live2DTransport transport)? onTransport;

  @override
  State<DesktopFrameSurface> createState() => _DesktopFrameSurfaceState();
}

class _DesktopFrameSurfaceState extends State<DesktopFrameSurface> {
  DesktopFrameLink? _owned;
  DesktopFrameLink? _link;
  String? _lastError;
  static const _texture = MethodChannel('live2d_ai/stage_texture');
  Timer? _resizeTimer;
  Timer? _statsTimer;
  int? _textureId;
  String? _openingName;
  bool _hideTexture = true;
  bool _readingStats = false;
  Size _logicalSize = Size.zero;
  double _dpr = 1;
  (int, int, double, Offset, int)? _lastSizeSent;
  bool _sendingViewport = false;

  bool get _native =>
      Platform.isWindows && widget.link == null && widget.port != null;

  @override
  void initState() {
    super.initState();
    _attach();
  }

  void _attach() {
    _owned = widget.link == null ? _createLink() : null;
    _link = widget.link ?? _owned;
    _link?.state.addListener(_onStateChanged);
    unawaited(_link?.connect());
  }

  DesktopFrameLink? _createLink() {
    final int? port = widget.port;
    if (port == null) return null;
    return DesktopFrameLink(
      uri: Uri.parse('ws://127.0.0.1:$port$desktopFramePath'),
      measurePresentedFps: _native || !widget.showFrameDiagnostics,
      onTransport: widget.onTransport,
      onSurface: _native
          ? (name) => _trackStageOperation(_openTexture(name))
          : null,
      onNativeTransportEvent: _native ? _onNativeTransport : null,
    );
  }

  void _onNativeTransport(String type) {
    if (type == 'connected') {
      _lastSizeSent = null;
      _scheduleResize();
    }
    if (type == 'offline') {
      _openingName = null;
      _lastSizeSent = null;
    }
    final hidden =
        type == 'no-model' || type == 'model-missing' || type == 'error';
    if (type != 'offline' &&
        type != 'connected' &&
        mounted &&
        hidden != _hideTexture) {
      setState(() => _hideTexture = hidden);
    }
  }

  Future<void> _openTexture(String name) async {
    if (_openingName == name) return;
    _openingName = name;
    try {
      final id = await _texture.invokeMethod<int>('open', name);
      if (!mounted || _openingName != name) {
        if (id != null) await _texture.invokeMethod<void>('close', id);
        return;
      }
      setState(() {
        _textureId = id;
      });
      _statsTimer ??= Timer.periodic(const Duration(milliseconds: 250), (_) {
        unawaited(_readStats());
      });
      await _readStats();
    } on PlatformException {
      if (mounted && _openingName == name) {
        _openingName = null;
        widget.onError?.call('无法连接宿主的共享画面。');
      }
    }
  }

  Future<void> _readStats() async {
    final id = _textureId;
    if (id == null || _readingStats || _link?.state.value.connected != true)
      return;
    _readingStats = true;
    try {
      final stats = await _texture.invokeMapMethod<String, Object?>('stats');
      if (!mounted || _textureId != id || stats == null || stats.isEmpty)
        return;
      final frameWidth = stats['width'] as int;
      final frameHeight = stats['height'] as int;
      if (frameWidth > 0 && frameHeight > 0) {
        final fps = (stats['textureFps'] as num).round();
        _link?.reportNativeFrame(stats['modelGeneration'] as int, fps);
      }
      final transport = _link?.transport;
      if (transport is DesktopTextTransport) {
        try {
          stats['targetFps'] = await transport.readTargetFps();
        } catch (_) {
          // 宿主状态暂时不可读时，保留纹理侧的实测数据。
        }
      }
      if (!mounted || _textureId != id) return;
      stageRenderDiagnostics.value = StageRenderDiagnostics(
        _logicalSize,
        _dpr,
        stats,
      );
    } on PlatformException {
      // The texture can be unregistered while a window is closing.
    } finally {
      _readingStats = false;
    }
  }

  void _updateViewport(Size logicalSize, double dpr) {
    if (_logicalSize == logicalSize && _dpr == dpr) return;
    _logicalSize = logicalSize;
    _dpr = dpr;
    _scheduleResize();
  }

  void _scheduleResize() {
    if (_logicalSize.isEmpty ||
        _sendingViewport ||
        _resizeTimer?.isActive == true)
      return;
    _resizeTimer = Timer(const Duration(milliseconds: 16), () async {
      final transport = _link?.transport;
      if (!mounted || transport == null || transport.isClosed) return;
      final wide = _logicalSize.width >= _logicalSize.height;
      final physical = _logicalSize * _dpr;
      final ratio = math.min(
        1.0,
        math.min(
          (wide ? 1920 : 1080) / physical.width,
          (wide ? 1080 : 1920) / physical.height,
        ),
      );
      final size = (
        math.max(1, (physical.width * ratio).round()),
        math.max(1, (physical.height * ratio).round()),
        widget.scale,
        widget.offset,
        widget.targetFps,
      );
      if (size == _lastSizeSent) return;
      _lastSizeSent = size;
      _sendingViewport = true;
      try {
        await transport.send(
          jsonEncode({
            'type': 'sync',
            'payload': {
              'viewport_width': size.$1,
              'viewport_height': size.$2,
              'viewport_scale': size.$3,
              'offset_x': size.$4.dx,
              'offset_y': size.$4.dy,
              'target_fps': size.$5,
            },
          }),
        );
      } on Exception {
        if (mounted && _lastSizeSent == size) {
          _lastSizeSent = null;
          widget.onError?.call('宿主未应用舞台设置。');
        }
      } finally {
        _sendingViewport = false;
        if (mounted && _lastSizeSent != null) _scheduleResize();
      }
    });
  }

  void _onStateChanged() {
    final String? error = _link?.state.value.error;
    if (error == _lastError) return;
    _lastError = error;
    if (error == null) return;
    widget.onError?.call(error);
  }

  @override
  void didUpdateWidget(DesktopFrameSurface oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.link != widget.link ||
        oldWidget.port != widget.port ||
        oldWidget.showFrameDiagnostics != widget.showFrameDiagnostics ||
        oldWidget.onTransport != widget.onTransport) {
      _link?.state.removeListener(_onStateChanged);
      unawaited(_owned?.dispose());
      _disposeTexture();
      _attach();
    } else if (_native &&
        (oldWidget.scale != widget.scale ||
            oldWidget.offset != widget.offset ||
            oldWidget.targetFps != widget.targetFps)) {
      _scheduleResize();
    }
  }

  @override
  void dispose() {
    _link?.state.removeListener(_onStateChanged);
    if (_owned case final owned?) _trackStageOperation(owned.dispose());
    _owned = null;
    _link = null;
    _disposeTexture();
    super.dispose();
  }

  void _disposeTexture() {
    _resizeTimer?.cancel();
    _statsTimer?.cancel();
    _statsTimer = null;
    _openingName = null;
    final id = _textureId;
    _textureId = null;
    if (id != null) {
      _trackStageOperation(_texture.invokeMethod<void>('close', id));
      stageRenderDiagnostics.value = null;
    }
  }

  @override
  Widget build(BuildContext context) {
    if (_native) {
      final dpr = MediaQuery.devicePixelRatioOf(context);
      return LayoutBuilder(
        builder: (context, constraints) {
          _updateViewport(constraints.biggest, dpr);
          final id = _textureId;
          if (id == null || _hideTexture) return const SizedBox.expand();
          return SizedBox.expand(
            child: Texture(textureId: id, filterQuality: FilterQuality.low),
          );
        },
      );
    }
    final DesktopFrameLink? link = _link;
    if (link == null) {
      return _placeholder(
        context,
        title: '桌面渲染面未连接宿主',
        detail: '从启动器进入会话后，宿主会在这里推送画面。',
      );
    }
    return ValueListenableBuilder<DesktopRenderState>(
      valueListenable: link.state,
      builder: (BuildContext context, DesktopRenderState state, Widget? child) {
        final ui.Image? image = state.image;
        if (!widget.showFrameDiagnostics) {
          if (image == null || !state.connected) return const SizedBox.shrink();
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted && identical(link, _link)) link.reportPresented(state);
          });
          return RawImage(
            image: image,
            fit: BoxFit.contain,
            filterQuality: FilterQuality.low,
          );
        }
        return Stack(
          fit: StackFit.expand,
          children: <Widget>[
            if (image != null)
              RawImage(
                image: image,
                fit: BoxFit.contain,
                filterQuality: FilterQuality.low,
              )
            else
              const SizedBox.shrink(),
            if (image == null)
              _placeholder(
                context,
                title: _titleFor(state),
                detail: state.error ?? '等待宿主推送第一帧。',
              )
            else
              Positioned(
                left: Space.s3,
                top: Space.s3,
                child: _statusPill(context, state),
              ),
          ],
        );
      },
    );
  }

  String _titleFor(DesktopRenderState state) {
    switch (state.connection) {
      case DesktopRenderConnection.idle:
        return '桌面渲染面未连接宿主';
      case DesktopRenderConnection.connecting:
        return '正在连接渲染面';
      case DesktopRenderConnection.connected:
        return '已连接，等待首帧';
      case DesktopRenderConnection.offline:
        return '渲染面已断开';
    }
  }

  Widget _placeholder(
    BuildContext context, {
    required String title,
    required String detail,
  }) {
    final TextTheme text = Theme.of(context).textTheme;
    final AppPalette palette = appPaletteOf(context);
    return Center(
      child: Container(
        padding: const EdgeInsets.all(Space.s5),
        decoration: BoxDecoration(
          color: palette.raised,
          borderRadius: BorderRadius.circular(AppRadius.md),
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Text(title, textAlign: TextAlign.center, style: text.titleSmall),
            const SizedBox(height: Space.s2),
            Text(detail, textAlign: TextAlign.center, style: text.bodySmall),
          ],
        ),
      ),
    );
  }

  Widget _statusPill(BuildContext context, DesktopRenderState state) {
    final TextTheme text = Theme.of(context).textTheme;
    final AppPalette palette = appPaletteOf(context);
    final String label =
        '已连接 · 第 ${state.seq ?? 0} 帧 · ${state.width ?? 0}x${state.height ?? 0}';
    return Container(
      padding: const EdgeInsets.symmetric(
        horizontal: Space.s3,
        vertical: Space.s1,
      ),
      decoration: BoxDecoration(
        color: palette.raised,
        borderRadius: BorderRadius.circular(AppRadius.sm),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Container(
            width: Space.s2,
            height: Space.s2,
            decoration: BoxDecoration(
              shape: BoxShape.circle,
              color: palette.success,
            ),
          ),
          const SizedBox(width: Space.s2),
          Text(label, style: text.labelSmall),
        ],
      ),
    );
  }
}
