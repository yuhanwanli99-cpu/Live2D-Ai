/// 启动器打开的原生会话窗口。不启用桌宠。
library;

import 'package:flutter/material.dart';

import '../ui/theme.dart';

class SessionApp extends StatelessWidget {
  const SessionApp({super.key});

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'Live2D-Ai 会话',
      theme: buildAppTheme(),
      home: const Scaffold(body: SessionBody()),
    );
  }
}

class SessionBody extends StatelessWidget {
  const SessionBody({super.key});

  @override
  Widget build(BuildContext context) {
    final TextTheme text = Theme.of(context).textTheme;
    return Padding(
      padding: const EdgeInsets.all(24),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Text('会话', style: text.titleLarge),
          const SizedBox(height: 12),
          Text('已从启动器打开。这一页不启用桌宠。', style: text.bodyMedium),
        ],
      ),
    );
  }
}
