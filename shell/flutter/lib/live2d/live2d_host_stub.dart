import 'package:flutter/material.dart';

import '../design/breakpoints.dart';
import '../design/tokens.dart';

import 'live2d_transport.dart';

/// 非 web 平台没有 `HtmlElementView`，不支持内嵌 `/render`。
const bool live2dHostSupported = false;

/// 与 `live2d_host_web.dart` 同签名的占位实现（条件导入的另一分支）。
///
/// 用 `Builder` 取一个 `BuildContext`：这里只是顶层函数、拿不到 context，
/// 而字号必须走 `TextTheme` 槽位（裸 `fontSize:` 被设计令牌门禁禁止）。
Widget buildLive2DHost({
  Key? key,
  required void Function(Live2DTransport transport) onTransport,
  required void Function(String message) onError,
}) {
  return Builder(
    builder: (BuildContext context) {
      final TextTheme text = Theme.of(context).textTheme;
      return LayoutBuilder(
        builder: (BuildContext context, BoxConstraints constraints) {
          // C3（2026-12-06）：会话窗口最小 420x320 时舞台区只剩约 113 dip；
          // 固定 48 图标 + 两段说明会纵向溢出（实测 15 px）。舞台区宽度走
          // Breakpoints.sizeClassOf（compact = 窄），紧凑态只留图标 + 一句短说明；
          // 整体再套 SingleChildScrollView，任何剩余高度都不溢出。
          final bool compact =
              Breakpoints.sizeClassOf(constraints.maxWidth).isCompact;
          return Center(
            child: SingleChildScrollView(
              padding: EdgeInsets.all(compact ? Space.s3 : Space.s6),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Icon(
                    Icons.desktop_access_disabled,
                    size: compact ? 28 : 48,
                  ),
                  SizedBox(height: compact ? Space.s2 : Space.s3),
                  Text(
                    'Live2D 舞台仅在 Web 平台可用',
                    textAlign: TextAlign.center,
                    style: compact ? text.bodyMedium : text.titleMedium,
                  ),
                  if (!compact) ...<Widget>[
                    const SizedBox(height: Space.s2),
                    Text(
                      '请执行 flutter build web 后，由 Rust 服务以 /app/ 托管并打开。',
                      textAlign: TextAlign.center,
                      style: text.bodySmall,
                    ),
                  ],
                ],
              ),
            ),
          );
        },
      );
    },
  );
}
