/// 启动器窗口。只画状态和三个动作，不进会话壳。
library;

import 'dart:async';

import 'package:flutter/material.dart';

import '../design/tokens.dart';
import '../ui/theme.dart';
import 'controller.dart';
import 'phase.dart';

class LauncherApp extends StatefulWidget {
  const LauncherApp({required this.controller, super.key});

  final LauncherController controller;

  @override
  State<LauncherApp> createState() => _LauncherAppState();
}

class _LauncherAppState extends State<LauncherApp> {
  @override
  void initState() {
    super.initState();
    widget.controller.addListener(_onChange);
  }

  @override
  void didUpdateWidget(LauncherApp oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller) {
      oldWidget.controller.removeListener(_onChange);
      widget.controller.addListener(_onChange);
    }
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
    return MaterialApp(
      title: 'Live2D-Ai',
      theme: buildAppTheme(),
      home: LauncherView(
        snapshot: widget.controller.snapshot,
        onStart: widget.controller.start,
        onStop: widget.controller.stop,
        onOpenSession: widget.controller.openSession,
        onInstallPackages: widget.controller.installFunctionPackages,
        installNotice: widget.controller.installNotice,
      ),
    );
  }
}

class LauncherView extends StatelessWidget {
  const LauncherView({
    required this.snapshot,
    required this.onStart,
    required this.onStop,
    this.onOpenSession,
    this.onInstallPackages,
    this.installNotice,
    super.key,
  });

  final LauncherSnapshot snapshot;
  final Future<void> Function() onStart;
  final Future<void> Function() onStop;
  final Future<void> Function()? onOpenSession;
  final Future<void> Function()? onInstallPackages;
  final String? installNotice;

  @override
  Widget build(BuildContext context) {
    final TextTheme text = Theme.of(context).textTheme;
    final String actionLabel = snapshot.phase == LauncherPhase.idle
        ? '启动'
        : '重试';
    return Scaffold(
      body: Align(
        alignment: Alignment.topCenter,
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 420),
          child: Padding(
            padding: const EdgeInsets.all(Space.s5),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text('Live2D-Ai', style: text.titleLarge),
                const SizedBox(height: Space.s2),
                Text('启动器', style: text.titleMedium),
                const SizedBox(height: Space.s4),
                Text(snapshot.phaseLabel, style: text.titleMedium),
                const SizedBox(height: Space.s2),
                Text(snapshot.message, style: text.bodyMedium),
                if (snapshot.port != null) ...<Widget>[
                  const SizedBox(height: Space.s2),
                  Text('端口 ${snapshot.port}', style: text.bodyMedium),
                ],
                const SizedBox(height: Space.s5),
                Wrap(
                  spacing: Space.s3,
                  runSpacing: Space.s2,
                  children: <Widget>[
                    if (snapshot.canStart)
                      FilledButton(
                        onPressed: () {
                          unawaited(onStart());
                        },
                        child: Text(actionLabel),
                      ),
                    if (snapshot.canStop)
                      OutlinedButton(
                        onPressed: () {
                          unawaited(onStop());
                        },
                        child: const Text('停止'),
                      ),
                    if (snapshot.phase == LauncherPhase.ready &&
                        onOpenSession != null)
                      FilledButton(
                        onPressed: () {
                          unawaited(onOpenSession!());
                        },
                        child: const Text('打开会话'),
                      ),
                    if (snapshot.phase == LauncherPhase.ready &&
                        onInstallPackages != null)
                      OutlinedButton(
                        onPressed: () {
                          unawaited(onInstallPackages!());
                        },
                        child: const Text('安装功能包'),
                      ),
                  ],
                ),
                if (installNotice != null) ...<Widget>[
                  const SizedBox(height: Space.s3),
                  Text(installNotice!, style: text.bodySmall),
                ],
                const SizedBox(height: Space.s5),
                Text('关闭本窗口不会停止宿主。', style: text.bodySmall),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
