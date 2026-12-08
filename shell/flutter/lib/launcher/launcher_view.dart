import 'dart:async';

import 'package:flutter/material.dart';

import '../design/theme_id.dart';
import '../design/tokens.dart';
import '../ui/theme.dart';
import 'controller.dart';
import 'function_packages_dialog.dart';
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
    final LauncherController controller = widget.controller;
    return MaterialApp(
      title: 'Live2D-Ai',
      debugShowCheckedModeBanner: false,
      theme: buildAppTheme(AppThemeId.blue),
      home: Builder(
        builder: (BuildContext context) => LauncherView(
          snapshot: controller.snapshot,
          onStart: controller.start,
          onStop: controller.stop,
          onOpenSession: controller.openSession,
          onManagePackages: controller.canManageFunctionPackages
              ? () async {
                  final installer = controller.createFunctionPackageInstaller();
                  if (installer != null) {
                    await showFunctionPackagesDialog(context, installer);
                  }
                }
              : null,
          installNotice: controller.installNotice,
        ),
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
    this.onManagePackages,
    this.installNotice,
    super.key,
  });

  final LauncherSnapshot snapshot;
  final Future<void> Function() onStart;
  final Future<void> Function() onStop;
  final Future<void> Function()? onOpenSession;
  final Future<void> Function()? onInstallPackages;
  final Future<void> Function()? onManagePackages;
  final String? installNotice;

  @override
  Widget build(BuildContext context) {
    final AppPalette palette = appPaletteOf(context);
    final TextTheme text = Theme.of(context).textTheme;
    final bool ready = snapshot.phase == LauncherPhase.ready;
    final bool starting = snapshot.phase == LauncherPhase.starting;
    final bool failed =
        snapshot.phase == LauncherPhase.failed ||
        snapshot.phase == LauncherPhase.portBusy;
    final Color statusColor = ready
        ? palette.success
        : (failed ? palette.danger : palette.ink);
    return Scaffold(
      body: SafeArea(
        child: DecoratedBox(
          decoration: BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.topLeft,
              end: Alignment.bottomRight,
              colors: <Color>[palette.surfaceAlt, palette.stage],
            ),
          ),
          child: Align(
            alignment: Alignment.topCenter,
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 520),
              child: SingleChildScrollView(
                padding: const EdgeInsets.all(Space.s5),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    Row(
                      children: <Widget>[
                        Container(
                          padding: const EdgeInsets.all(Space.s3),
                          decoration: BoxDecoration(
                            color: palette.accent,
                            borderRadius: BorderRadius.circular(AppRadius.md),
                          ),
                          child: Icon(
                            Icons.graphic_eq_rounded,
                            color: palette.onAccent,
                          ),
                        ),
                        const SizedBox(width: Space.s3),
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              Text('Live2D-Ai', style: text.headlineSmall),
                              Text('启动器', style: text.bodyMedium),
                            ],
                          ),
                        ),
                      ],
                    ),
                    const SizedBox(height: Space.s5),
                    DecoratedBox(
                      decoration: BoxDecoration(
                        color: palette.surfaceAlt,
                        borderRadius: BorderRadius.circular(AppRadius.lg),
                      ),
                      child: Padding(
                        padding: const EdgeInsets.all(Space.s4),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: <Widget>[
                            Row(
                              children: <Widget>[
                                Icon(
                                  ready
                                      ? Icons.check_circle_outline
                                      : (failed
                                            ? Icons.error_outline
                                            : Icons.power_settings_new),
                                  color: statusColor,
                                ),
                                const SizedBox(width: Space.s2),
                                Expanded(
                                  child: Text(
                                    snapshot.phaseLabel,
                                    style: text.titleMedium?.copyWith(
                                      color: statusColor,
                                    ),
                                  ),
                                ),
                                if (snapshot.port case final int port)
                                  Text('端口 $port', style: text.bodySmall),
                              ],
                            ),
                            const SizedBox(height: Space.s2),
                            SelectableText(
                              snapshot.message,
                              style: text.bodyMedium,
                            ),
                            if (ready)
                              Padding(
                                padding: const EdgeInsets.only(top: Space.s1),
                                child: Text(
                                  '关闭本窗口不会停止宿主。',
                                  style: text.bodySmall,
                                ),
                              ),
                            if (starting) ...<Widget>[
                              const SizedBox(height: Space.s3),
                              const LinearProgressIndicator(),
                            ],
                            const SizedBox(height: Space.s4),
                            Wrap(
                              spacing: Space.s2,
                              runSpacing: Space.s2,
                              children: <Widget>[
                                if (snapshot.canStart)
                                  FilledButton.icon(
                                    onPressed: () => unawaited(onStart()),
                                    icon: const Icon(Icons.play_arrow_rounded),
                                    label: Text(
                                      snapshot.phase == LauncherPhase.idle
                                          ? '启动'
                                          : '重试',
                                    ),
                                  ),
                                if (ready && onOpenSession != null)
                                  FilledButton.icon(
                                    onPressed: () =>
                                        unawaited(onOpenSession!()),
                                    icon: const Icon(Icons.chat_bubble_outline),
                                    label: const Text('打开会话'),
                                  ),
                                if (snapshot.canStop)
                                  OutlinedButton(
                                    onPressed: () => unawaited(onStop()),
                                    child: const Text('停止'),
                                  ),
                              ],
                            ),
                          ],
                        ),
                      ),
                    ),
                    if (ready &&
                        (onManagePackages != null ||
                            onInstallPackages != null)) ...<Widget>[
                      const SizedBox(height: Space.s2),
                      ListTile(
                        contentPadding: const EdgeInsets.symmetric(
                          horizontal: Space.s2,
                        ),
                        leading: const Icon(Icons.extension_outlined),
                        title: Text(onManagePackages != null ? '功能包' : '安装功能包'),
                        subtitle: onManagePackages != null
                            ? const Text('管理桌宠等可选扩展')
                            : null,
                        trailing: const Icon(Icons.chevron_right),
                        onTap: () => unawaited(
                          (onManagePackages ?? onInstallPackages!)(),
                        ),
                      ),
                    ],
                    if (installNotice case final String notice)
                      Padding(
                        padding: const EdgeInsets.only(top: Space.s2),
                        child: Text(notice, style: text.bodySmall),
                      ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
