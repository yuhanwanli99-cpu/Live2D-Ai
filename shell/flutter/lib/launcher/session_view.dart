/// 启动器打开的原生会话窗口。绑定 [SessionController]，不启用桌宠。
library;

import 'package:flutter/material.dart';

import '../design/tokens.dart';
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
    final String clock = client.textSeq == null
        ? '等待句子'
        : '句子 ${client.textSeq} 口型 ${client.audioSeq}';
    return Scaffold(
      body: Padding(
        padding: const EdgeInsets.all(Space.s6),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Text('会话', style: text.titleLarge),
            const SizedBox(height: 12),
            Text(
              client.settingSaved ? '设置已写入' : '正在写入设置',
              style: text.bodyMedium,
            ),
            const SizedBox(height: 12),
            Text(
              client.assistant.isEmpty ? '等待回复' : client.assistant,
              style: text.bodyLarge,
            ),
            const SizedBox(height: 12),
            Text(clock, style: text.bodyMedium),
          ],
        ),
      ),
    );
  }
}
