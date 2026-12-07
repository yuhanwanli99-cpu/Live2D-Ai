/// 非 web 分支的宿主选择器。
///
/// - 有 `LIVE2D_AI_PORT`（会话入口注入）→ 桌面宿主：二进制帧 +
///   同一条 WS 上的文本 JSON 通道（ready/loaded/fps ↔ sync/preset）；
/// - 没有 → 沿用 [live2d_host_stub] 占位（VM 测试与普通桌面启动的行为）。
///
/// 只有 `dart.library.io` 为真时才会编译本文件；web 仍走 iframe 实现。
library;

import 'dart:io';

import 'package:flutter/material.dart';

import 'live2d_host_desktop.dart' as desktop;
import 'live2d_host_stub.dart' as stub;
import 'live2d_transport.dart';

/// 桌面帧宿主是否可用（由运行时端口决定，见 [buildLive2DHost]）。
const bool live2dHostSupported = false;

/// 与 stub/web 同签名；按运行时端口在 stub 与桌面帧宿主之间选择。
Widget buildLive2DHost({
  Key? key,
  int? desktopPort,
  required void Function(Live2DTransport transport) onTransport,
  required void Function(String message) onError,
}) {
  final bool hasPort =
      desktopPort != null ||
      int.tryParse(Platform.environment['LIVE2D_AI_PORT'] ?? '') != null;
  if (!hasPort) {
    return stub.buildLive2DHost(
      key: key,
      onTransport: onTransport,
      onError: onError,
    );
  }
  return desktop.buildLive2DHost(
    key: key,
    desktopPort: desktopPort,
    onTransport: onTransport,
    onError: onError,
  );
}
