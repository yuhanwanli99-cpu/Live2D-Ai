/// 桌面渲染面宿主：从宿主的二进制帧通道收 RGBA 帧，交给 [RawImage] 呈现。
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
/// # 连接口径
///
/// 端口取会话入口注入的 `LIVE2D_AI_PORT`；没有该变量时（普通桌面启动、
/// `flutter test`）**不发起任何网络连接**，只显示未连接占位——测试与开发机
/// 不会被意外连到本机真宿主。断线后按 [DesktopFrameLink.reconnectDelay] 重连，
/// 状态通过 [DesktopRenderState] 暴露，不崩。
library;

import 'dart:async';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';

import '../design/tokens.dart';
import '../ui/theme.dart';
import 'live2d_transport.dart';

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
  });

  /// 帧通道地址，例如 `ws://127.0.0.1:18080/ws/render`。
  final Uri uri;

  final bool autoReconnect;
  final Duration reconnectDelay;
  final Duration connectTimeout;

  /// 当前状态（UI 用 [ValueListenableBuilder] 订阅）。
  final ValueNotifier<DesktopRenderState> state =
      ValueNotifier<DesktopRenderState>(const DesktopRenderState());

  WebSocket? _socket;
  Timer? _retry;
  bool _disposed = false;
  bool _connecting = false;

  bool get disposed => _disposed;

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
    try {
      final WebSocket socket = await WebSocket.connect(uri.toString())
          .timeout(connectTimeout);
      if (_disposed) {
        unawaited(socket.close());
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
      final DesktopRenderState current = state.value;
      _emit(
        DesktopRenderState(
          connection: DesktopRenderConnection.connected,
          frames: current.frames,
          seq: current.seq,
          image: current.image,
        ),
      );
    } catch (error) {
      _onClosed('帧通道连接失败：$error');
    } finally {
      _connecting = false;
    }
  }

  void _onMessage(Object? data) {
    if (_disposed) return;
    final Uint8List? bytes = _asBytes(data);
    if (bytes == null) {
      _emitError('帧通道收到非二进制消息');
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
    ui.decodeImageFromPixels(
      frame.rgba,
      frame.width,
      frame.height,
      ui.PixelFormat.rgba8888,
      (ui.Image image) => _onImage(frame.seq, image),
      rowBytes: frame.width * 4,
    );
  }

  void _onImage(int seq, ui.Image image) {
    if (_disposed) {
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

  void _onClosed(String? error) {
    _socket = null;
    if (_disposed) return;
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
    _retry?.cancel();
    _retry = null;
    final WebSocket? socket = _socket;
    _socket = null;
    final ui.Image? image = state.value.image;
    state.value = const DesktopRenderState(
      connection: DesktopRenderConnection.offline,
    );
    state.dispose();
    image?.dispose();
    await socket?.close();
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
/// 与 web/stub 同签名。本步只做**帧呈现**：JSON 模型协议（sync/model/preset）
/// 仍只在 web iframe 通道上跑，桌面侧接入是后续步骤，所以这里不回调
/// [onTransport]（帧通道不是 JSON 通道）。[onError] 用于把通道错误接到舞台。
Widget buildLive2DHost({
  Key? key,
  required void Function(Live2DTransport transport) onTransport,
  required void Function(String message) onError,
}) {
  return DesktopFrameSurface(
    key: key,
    port: resolveDesktopRenderPort(Platform.environment),
    onError: onError,
  );
}

/// 桌面帧呈现面：RawImage + 连接状态角标。
///
/// [port] 为空（未在会话窗口里/测试）时不连接，只显示未连接占位；
/// [link] 供测试注入已连接好的通道（注入的 link 由调用方 dispose）。
class DesktopFrameSurface extends StatefulWidget {
  const DesktopFrameSurface({super.key, this.port, this.link, this.onError});

  final int? port;
  final DesktopFrameLink? link;
  final void Function(String message)? onError;

  @override
  State<DesktopFrameSurface> createState() => _DesktopFrameSurfaceState();
}

class _DesktopFrameSurfaceState extends State<DesktopFrameSurface> {
  DesktopFrameLink? _owned;
  DesktopFrameLink? _link;
  String? _lastError;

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
    );
  }

  void _onStateChanged() {
    final String? error = _link?.state.value.error;
    if (error == null || error == _lastError) return;
    _lastError = error;
    widget.onError?.call(error);
  }

  @override
  void didUpdateWidget(DesktopFrameSurface oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.link != widget.link || oldWidget.port != widget.port) {
      _link?.state.removeListener(_onStateChanged);
      unawaited(_owned?.dispose());
      _attach();
    }
  }

  @override
  void dispose() {
    _link?.state.removeListener(_onStateChanged);
    unawaited(_owned?.dispose());
    _owned = null;
    _link = null;
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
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
