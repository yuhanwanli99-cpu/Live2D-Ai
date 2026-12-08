import 'package:flutter/material.dart';

/// 盖在舞台上的面板拦住点击。面板收起后，手势交回舞台。
class StagePointerInterceptor extends StatelessWidget {
  const StagePointerInterceptor({required this.child, this.enabled = true, super.key});

  final Widget child;
  final bool enabled;

  @override
  Widget build(BuildContext context) => IgnorePointer(
    ignoring: !enabled,
    child: Listener(behavior: HitTestBehavior.opaque, child: child),
  );
}
