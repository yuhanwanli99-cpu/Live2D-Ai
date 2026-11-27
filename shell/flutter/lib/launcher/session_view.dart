/// 启动器打开的原生会话窗口。绑定 [SessionController]，不启用桌宠。
///
/// 2026-11-27（M2）：上半条是会话状态，下面接 [Live2DStage]；
/// 舞台由 LIVE2D_AI_PORT（会话入口注入）选到桌面帧宿主，无该变量时保持占位。
library;

import 'package:flutter/material.dart';

import '../design/tokens.dart';
import '../live2d/live2d_stage.dart';
import '../ui/theme.dart';
import 'session_client.dart';

class SessionApp extends StatelessWidget {
  const SessionApp({required this.controller, super.key});

  final SessionController controller;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'Live2D-Ai 会话',
      theme: buildAppTheme(),
      home: SessionBody(controller: controller),
    );
  }
}

class SessionBody extends StatefulWidget {
  const SessionBody({required this.controller, super.key});

  final SessionController controller;

  @override
  State<SessionBody> createState() => _SessionBodyState();
}

class _SessionBodyState extends State<SessionBody> {
  @override
  void initState() {
    super.initState();
    widget.controller.addListener(_onChange);
  }

  @override
  void dispose() {
    widget.controller.removeListener(_onChange);
    super.dispose();
  }

  void _onChange() {
    if (mounted) setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    final SessionController client = widget.controller;
    final TextTheme text = Theme.of(context).textTheme;
    final int? textSeq = client.textSeq;
    final int? audioSeq = client.audioSeq;
    final String clock = textSeq == null ? '等待句子' : '句子 $textSeq 口型 $audioSeq';
    return Scaffold(
      body: SafeArea(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.fromLTRB(
                Space.s4,
                Space.s3,
                Space.s4,
                Space.s3,
              ),
              child: Row(
                children: <Widget>[
                  Text('会话', style: text.titleMedium),
                  const SizedBox(width: Space.s4),
                  Expanded(
                    child: Text(
                      client.assistant.isEmpty ? '等待回复' : client.assistant,
                      style: text.bodyMedium,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  const SizedBox(width: Space.s4),
                  Text(clock, style: text.bodySmall),
                  const SizedBox(width: Space.s4),
                  Text(
                    client.settingSaved ? '设置已写入' : '正在写入设置',
                    style: text.bodySmall,
                  ),
                ],
              ),
            ),
            const Divider(height: 1),
            const Expanded(child: ClipRect(child: Live2DStage())),
          ],
        ),
      ),
    );
  }
}
