/// 桌面帧通道单测（M2 Step2-Dart）。
///
/// 用真实 `dart:io` HttpServer + WebSocketTransformer 起假宿主，按
/// `live2d_host_desktop.dart` 头注里的协议发二进制 RGBA 帧，断言：
/// 解析（含 20/16 字节头两种口径）、解码后的图像尺寸与序号、乱序丢弃、
/// 断线状态、以及 [DesktopFrameSurface] 真的用 [RawImage] 呈现。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/live2d/live2d_bridge.dart';
import 'package:live2d_ai_shell/live2d/live2d_host_desktop.dart';
import 'package:live2d_ai_shell/live2d/live2d_transport.dart';
import 'package:live2d_ai_shell/ui/theme.dart';

/// 组一帧：magic + width + height + seq (+ reserved) + RGBA 像素。
Uint8List frameBytes({
  required int width,
  required int height,
  required int seq,
  int r = 0x10,
  int g = 0x20,
  int b = 0x30,
  int a = 0xFF,
  bool compat16 = false,
  int reserved = 0,
}) {
  final int header = compat16
      ? desktopFrameHeaderBytesCompat
      : desktopFrameHeaderBytes;
  final Uint8List out = Uint8List(header + width * height * 4);
  for (int i = 0; i < desktopFrameMagic.length; i++) {
    out[i] = desktopFrameMagic[i];
  }
  final ByteData head = ByteData.sublistView(out, 0, header);
  head.setUint32(4, width, Endian.little);
  head.setUint32(8, height, Endian.little);
  head.setUint32(12, seq, Endian.little);
  if (!compat16) head.setUint32(16, reserved, Endian.little);
  for (int i = 0; i < width * height; i++) {
    final int base = header + i * 4;
    out[base] = r;
    out[base + 1] = g;
    out[base + 2] = b;
    out[base + 3] = a;
  }
  return out;
}

class _LoopbackHttpOverrides extends HttpOverrides {}

/// 测试宿主接收舞台设置，其余普通 HTTP 返回 404，`/ws/render` 升级成 WebSocket。
class FakeFrameServer {
  FakeFrameServer._(this._server, this._completer);

  final HttpServer _server;
  final Completer<WebSocket> _completer;
  final List<WebSocket> sockets = <WebSocket>[];

  /// 记录舞台设置请求的来源和内容。
  final List<(String?, Object?)> renderSettings = [];

  int get port => _server.port;

  Uri get uri => Uri.parse('ws://127.0.0.1:$port$desktopFramePath');

  static Future<FakeFrameServer> start() async {
    final HttpServer server = await HttpServer.bind(
      InternetAddress.loopbackIPv4,
      0,
    );
    final Completer<WebSocket> completer = Completer<WebSocket>();
    final FakeFrameServer fake = FakeFrameServer._(server, completer);
    server.listen((HttpRequest request) async {
      if (request.method == 'PATCH' &&
          request.uri.path == '/api/v1/render/control') {
        fake.renderSettings.add((
          request.headers.value('origin'),
          jsonDecode(await utf8.decoder.bind(request).join()),
        ));
        request.response.statusCode = HttpStatus.ok;
        await request.response.close();
        return;
      }
      final bool upgrade =
          request.uri.path == desktopFramePath &&
          WebSocketTransformer.isUpgradeRequest(request);
      if (!upgrade) {
        request.response.statusCode = HttpStatus.notFound;
        await request.response.close();
        return;
      }
      final WebSocket socket = await WebSocketTransformer.upgrade(request);
      fake.sockets.add(socket);
      socket.listen((_) {});
      if (!completer.isCompleted) completer.complete(socket);
    });
    return fake;
  }

  Future<WebSocket> get firstSocket => _completer.future;

  WebSocket get socket => sockets.single;

  Future<void> dispose() async {
    for (final WebSocket socket in sockets) {
      await socket.close();
    }
    await _server.close(force: true);
  }
}

/// 轮询等一个条件成立（真实异步，不用假时钟）。
Future<void> waitFor(
  bool Function() predicate, {
  Duration timeout = const Duration(seconds: 5),
  String? reason,
}) async {
  final DateTime deadline = DateTime.now().add(timeout);
  while (DateTime.now().isBefore(deadline)) {
    if (predicate()) return;
    await Future<void>.delayed(const Duration(milliseconds: 5));
  }
  fail('等待超时：${reason ?? "条件"}');
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides? originalHttp;
  setUp(() {
    originalHttp = HttpOverrides.current;
    HttpOverrides.global = _LoopbackHttpOverrides();
  });
  tearDown(() => HttpOverrides.global = originalHttp);

  group('帧解析', () {
    test('规范 20 字节头：像素起点 = 20，seq/尺寸原样', () {
      final DesktopFrame? frame = DesktopFrame.tryParse(
        frameBytes(width: 3, height: 2, seq: 7),
      );
      expect(frame, isNotNull);
      expect(frame!.width, 3);
      expect(frame.height, 2);
      expect(frame.seq, 7);
      expect(frame.rgba.length, 3 * 2 * 4);
    });

    test('兼容 16 字节头（无保留字段）也能解析', () {
      final DesktopFrame? frame = DesktopFrame.tryParse(
        frameBytes(width: 1, height: 1, seq: 9, compat16: true),
      );
      expect(frame, isNotNull);
      expect(frame!.seq, 9);
      expect(frame.rgba.length, 4);
    });

    test('非法帧全部拒绝：短包 / magic 错 / 尺寸 0 / 长度对不上 / 保留非 0', () {
      final Uint8List ok = frameBytes(width: 2, height: 2, seq: 1);
      expect(DesktopFrame.tryParse(Uint8List.sublistView(ok, 0, 15)), isNull);
      final Uint8List badMagic = Uint8List.fromList(ok);
      badMagic[0] = 0x2A;
      expect(DesktopFrame.tryParse(badMagic), isNull);
      final Uint8List zeroSize = frameBytes(width: 1, height: 1, seq: 1);
      ByteData.sublistView(zeroSize).setUint32(8, 0, Endian.little);
      expect(DesktopFrame.tryParse(zeroSize), isNull);
      expect(
        DesktopFrame.tryParse(Uint8List(desktopFrameHeaderBytes + 3)),
        isNull,
      );
      expect(
        DesktopFrame.tryParse(
          frameBytes(width: 1, height: 1, seq: 1, reserved: 1),
        ),
        isNull,
      );
    });

    test('端口只认合法的 LIVE2D_AI_PORT', () {
      expect(resolveDesktopRenderPort(<String, String>{}), isNull);
      expect(
        resolveDesktopRenderPort(<String, String>{'LIVE2D_AI_PORT': 'x'}),
        isNull,
      );
      expect(
        resolveDesktopRenderPort(<String, String>{'LIVE2D_AI_PORT': '0'}),
        isNull,
      );
      expect(
        resolveDesktopRenderPort(<String, String>{'LIVE2D_AI_PORT': '18080'}),
        18080,
      );
    });
  });

  group('帧通道（真 WebSocket 假服务）', () {
    test('卸载舞台关闭 TCP，由宿主确认帧连接已断开', () async {
      final server = await FakeFrameServer.start();
      final link = DesktopFrameLink(uri: server.uri, autoReconnect: false);
      addTearDown(server.dispose);
      addTearDown(link.dispose);
      await link.connect();
      expect(link.state.value.connection, DesktopRenderConnection.connected);
      final peer = await server.firstSocket;

      await link.dispose();
      await waitFor(() => peer.closeCode != null, reason: '宿主收到 TCP 关闭');
      expect(peer.closeCode, WebSocketStatus.abnormalClosure);
    });

    test('3 帧：序号递增、尺寸变化、图像按帧解码', () async {
      final FakeFrameServer server = await FakeFrameServer.start();
      final DesktopFrameLink link = DesktopFrameLink(
        uri: server.uri,
        autoReconnect: false,
      );
      addTearDown(() async {
        await link.dispose();
        await server.dispose();
      });
      await link.connect();
      await server.firstSocket;
      await waitFor(() => link.state.value.connected, reason: '连上假宿主');
      final WebSocket socket = server.socket;

      socket.add(frameBytes(width: 2, height: 2, seq: 1));
      await waitFor(() => link.state.value.seq == 1, reason: '第 1 帧');
      expect(link.state.value.width, 2);
      expect(link.state.value.height, 2);

      socket.add(frameBytes(width: 3, height: 1, seq: 2));
      await waitFor(() => link.state.value.seq == 2, reason: '第 2 帧');
      expect(link.state.value.image!.width, 3);
      expect(link.state.value.image!.height, 1);

      socket.add(frameBytes(width: 4, height: 3, seq: 3));
      await waitFor(() => link.state.value.seq == 3, reason: '第 3 帧');
      final ui.Image image = link.state.value.image!;
      expect(image.width, 4);
      expect(image.height, 3);
      expect(link.state.value.frames, 3);
      expect(link.state.value.connected, isTrue);
      expect(link.state.value.error, isNull);
    });

    test('乱序 / 重复帧被丢弃：序号不倒退、帧数不虚增', () async {
      final FakeFrameServer server = await FakeFrameServer.start();
      final DesktopFrameLink link = DesktopFrameLink(
        uri: server.uri,
        autoReconnect: false,
      );
      addTearDown(() async {
        await link.dispose();
        await server.dispose();
      });
      await link.connect();
      await server.firstSocket;
      await waitFor(() => link.state.value.connected);
      final WebSocket socket = server.socket;

      socket.add(frameBytes(width: 2, height: 2, seq: 5));
      await waitFor(() => link.state.value.seq == 5);
      final int framesAfter5 = link.state.value.frames;

      socket.add(frameBytes(width: 2, height: 2, seq: 4));
      await Future<void>.delayed(const Duration(milliseconds: 50));
      expect(link.state.value.seq, 5, reason: '旧序号不许覆盖新帧');
      expect(link.state.value.frames, framesAfter5);

      socket.add(frameBytes(width: 2, height: 2, seq: 5));
      await Future<void>.delayed(const Duration(milliseconds: 50));
      expect(link.state.value.seq, 5);
      expect(link.state.value.frames, framesAfter5);
    });

    test('产品 FPS 只统计新呈现帧，不显示宿主帧率', () async {
      final FakeFrameServer server = await FakeFrameServer.start();
      addTearDown(server.dispose);
      final List<int> observed = <int>[];
      final DesktopFrameLink link = DesktopFrameLink(
        uri: server.uri,
        autoReconnect: false,
        measurePresentedFps: true,
        onTransport: (Live2DTransport transport) {
          transport.events.listen((String raw) {
            final Map<String, dynamic> message =
                jsonDecode(raw) as Map<String, dynamic>;
            if (message['type'] == 'fps') {
              observed.add((message['fps'] as num).round());
            }
          });
        },
      );
      addTearDown(link.dispose);
      await link.connect();
      final WebSocket socket = await server.firstSocket;
      socket
        ..add('{"type":"fps","fps":999}')
        ..add(frameBytes(width: 2, height: 2, seq: 1));
      await waitFor(() => link.state.value.seq == 1);
      for (int i = 0; i < 8; i++) {
        link.reportPresented(link.state.value);
      }
      await Future<void>.delayed(const Duration(milliseconds: 1050));
      expect(observed, isEmpty);
      socket.add(frameBytes(width: 2, height: 2, seq: 2));
      await waitFor(() => link.state.value.seq == 2);
      link.reportPresented(link.state.value);
      await waitFor(() => observed.isNotEmpty);
      expect(observed.single, inInclusiveRange(1, 2));
    });

    test('停用清除旧画面，宿主重启后接收较小的帧号', () async {
      final FakeFrameServer server = await FakeFrameServer.start();
      addTearDown(server.dispose);
      final DesktopFrameLink link = DesktopFrameLink(
        uri: server.uri,
        reconnectDelay: const Duration(milliseconds: 20),
      );
      addTearDown(link.dispose);
      await link.connect();
      final WebSocket initial = await server.firstSocket;
      initial.add(frameBytes(width: 2, height: 2, seq: 20));
      await waitFor(() => link.state.value.image != null);
      initial.add('{"type":"no-model"}');
      await waitFor(() => link.state.value.image == null);
      await initial.close();
      await waitFor(() => server.sockets.length == 2);
      server.sockets.last.add(frameBytes(width: 2, height: 2, seq: 1));
      await waitFor(() => link.state.value.seq == 1);
      expect(link.state.value.frames, 2);
    });

    test('断线：状态转 offline 且带错误，不崩', () async {
      final FakeFrameServer server = await FakeFrameServer.start();
      final DesktopFrameLink link = DesktopFrameLink(
        uri: server.uri,
        autoReconnect: false,
      );
      addTearDown(link.dispose);
      await link.connect();
      await server.firstSocket;
      await waitFor(() => link.state.value.connected);
      final WebSocket socket = server.socket;
      socket.add(frameBytes(width: 2, height: 2, seq: 1));
      await waitFor(() => link.state.value.seq == 1);

      await socket.close();
      await waitFor(
        () => link.state.value.connection == DesktopRenderConnection.offline,
        reason: '断线后进 offline',
      );
      expect(link.state.value.error, isNotNull);
      // 断线后仍保留最后一帧（不黑屏、不崩）。
      expect(link.state.value.hasFrame, isTrue);
      await server.dispose();
    });

    test('连上后 onTransport 恰好一次；ready/loaded/fps 三条文本帧进 events', () async {
      final FakeFrameServer server = await FakeFrameServer.start();
      final List<Live2DTransport> transports = <Live2DTransport>[];
      final DesktopFrameLink link = DesktopFrameLink(
        uri: server.uri,
        autoReconnect: false,
        onTransport: transports.add,
      );
      addTearDown(() async {
        await link.dispose();
        await server.dispose();
      });
      await link.connect();
      await server.firstSocket;
      await waitFor(() => transports.length == 1, reason: 'onTransport 回调一次');
      final Live2DTransport transport = transports.single;
      final List<String> events = <String>[];
      final StreamSubscription<String> sub = transport.events.listen(
        events.add,
      );
      addTearDown(sub.cancel);

      server.socket.add('{"version":1,"type":"ready","payload":{}}');
      server.socket.add(
        '{"version":1,"type":"loaded","payload":{"url":"/model/x.model3.json"}}',
      );
      server.socket.add('{"version":1,"type":"fps","payload":{"fps":30}}');
      await waitFor(() => events.length == 3, reason: 'events 收到三条');
      expect(events[0], contains('"ready"'));
      expect(events[1], contains('"loaded"'));
      expect(events[2], contains('"fps"'));
      expect(transports.length, 1, reason: '同一次连接只回调一次');
      // 接了文本通道不影响二进制帧。
      server.socket.add(frameBytes(width: 2, height: 1, seq: 1));
      await waitFor(() => link.state.value.seq == 1, reason: '二进制帧照旧');
    });

    test('口型等舞台设置通过同源 HTTP 送到宿主', () async {
      final fake = await FakeFrameServer.start();
      addTearDown(fake.dispose);
      // Flutter 测试默认拦截 HTTP 并返回 400。这里需要真的访问本机测试服务器。
      await HttpOverrides.runWithHttpOverrides(() async {
        final ready = Completer<Live2DTransport>();
        final link = DesktopFrameLink(
          uri: fake.uri,
          onTransport: ready.complete,
        );
        try {
          await link.connect();
          final transport = await ready.future;
          await transport.send(
            '{"type":"sync","payload":{"lipSync":false,"scale":1.2}}',
          );
        } finally {
          await link.dispose();
        }
      }, _LoopbackHttpOverrides());
      final (origin, payload) = fake.renderSettings.single;
      expect(origin, 'http://127.0.0.1:${fake.port}');
      expect(payload, {'lipSync': false});
    });

    test('共享纹理读到新模型的序号后才通知舞台加载完成', () async {
      final server = await FakeFrameServer.start();
      addTearDown(server.dispose);
      final names = <String>[];
      final nativeEvents = <String>[];
      final messages = <String>[];
      final link = DesktopFrameLink(
        uri: server.uri,
        autoReconnect: false,
        measurePresentedFps: true,
        onSurface: names.add,
        onNativeTransportEvent: nativeEvents.add,
        onTransport: (transport) => transport.events.listen(messages.add),
      );
      addTearDown(link.dispose);
      await link.connect();
      final socket = await server.firstSocket;
      const mapping = r'Local\Live2DAi-stage-55000-1';
      socket.add(jsonEncode({'type': 'surface', 'name': mapping}));
      socket.add(frameBytes(width: 2, height: 2, seq: 1));
      socket.add('{"type":"loaded","modelGeneration":3}');
      await waitFor(() => nativeEvents.contains('loaded'));
      expect(names, [mapping]);
      expect(link.state.value.image, isNull);
      link.reportNativeFrame(2, 60);
      await waitFor(() => messages.any((message) => message.contains('"fps"')));
      expect(messages.any((message) => message.contains('"loaded"')), isFalse);
      link.reportNativeFrame(3, 60);
      await waitFor(
        () => messages.any((message) => message.contains('"loaded"')),
      );
    });

    test('接桥：收到 ready 后 Live2DBridge.isReady 为真', () async {
      final FakeFrameServer server = await FakeFrameServer.start();
      final List<Live2DTransport> transports = <Live2DTransport>[];
      final DesktopFrameLink link = DesktopFrameLink(
        uri: server.uri,
        autoReconnect: false,
        onTransport: transports.add,
      );
      addTearDown(() async {
        await link.dispose();
        await server.dispose();
      });
      await link.connect();
      await server.firstSocket;
      await waitFor(() => transports.length == 1);
      final Live2DBridge bridge = Live2DBridge(transports.single);
      addTearDown(bridge.dispose);
      expect(bridge.isReady, isFalse);
      bridge.start();
      server.socket.add('{"version":1,"type":"ready","payload":{}}');
      await waitFor(() => bridge.isReady, reason: '桥进入 ready');
      expect(bridge.isReady, isTrue);
    });

    test('断线：transport 实例保留但 events 结束', () async {
      final FakeFrameServer server = await FakeFrameServer.start();
      final List<Live2DTransport> transports = <Live2DTransport>[];
      final DesktopFrameLink link = DesktopFrameLink(
        uri: server.uri,
        autoReconnect: false,
        onTransport: transports.add,
      );
      addTearDown(link.dispose);
      await link.connect();
      await server.firstSocket;
      await waitFor(() => transports.length == 1);
      final Completer<void> done = Completer<void>();
      final StreamSubscription<String> sub = transports.single.events.listen(
        (String _) {},
        onDone: () {
          if (!done.isCompleted) done.complete();
        },
      );
      addTearDown(sub.cancel);
      await server.socket.close();
      await waitFor(
        () => link.state.value.connection == DesktopRenderConnection.offline,
      );
      await done.future.timeout(const Duration(seconds: 3));
      expect(link.transport, same(transports.single), reason: '实例保留');
      expect(link.transport!.isClosed, isTrue);
      await server.dispose();
    });

    testWidgets('RawImage 真的呈现解码后的帧', (WidgetTester tester) async {
      // testWidgets 的默认 zone 是假时钟：真实 socket / HttpServer 必须放进
      // runAsync，否则 bind/connect 的 Future 永远不完成（会挂死整次测试）。
      late FakeFrameServer server;
      late DesktopFrameLink link;
      await tester.runAsync(() async {
        server = await FakeFrameServer.start();
        link = DesktopFrameLink(uri: server.uri, autoReconnect: false);
        await link.connect();
        await server.firstSocket;
        await waitFor(() => link.state.value.connected);
        server.socket.add(frameBytes(width: 4, height: 3, seq: 1));
        await waitFor(() => link.state.value.seq == 1);
      });
      await tester.pumpWidget(
        MaterialApp(
          theme: buildAppTheme(),
          home: Scaffold(body: DesktopFrameSurface(link: link)),
        ),
      );
      await tester.pump();
      expect(find.byType(RawImage), findsOneWidget);
      final RawImage raw = tester.widget<RawImage>(find.byType(RawImage));
      expect(raw.image, isNotNull);
      expect(raw.image!.width, 4);
      expect(raw.image!.height, 3);
      expect(find.text('桌面渲染面未连接宿主'), findsNothing, reason: '有帧时不再画未连接占位');
      expect(find.textContaining('已连接'), findsOneWidget);
      // 卸载 widget 后再释放通道，避免 ValueListenable 已 dispose；释放同样
      // 是真实网络操作，放回 runAsync。
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.runAsync(() async {
        await link.dispose();
        await server.dispose();
      });
    });
  });
}
