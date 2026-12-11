/// Windows 原生独立 Mod 启动器界面（启动台 + Mod 工坊，严格使用设计令牌）。
library;

import 'dart:async';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';

import '../design/breakpoints.dart';
import '../design/tokens.dart';
import '../ui/theme.dart';
import 'function_packages.dart';
import 'phase.dart';

enum _LauncherTab { launchpad, mods }

class LauncherHomeView extends StatefulWidget {
  const LauncherHomeView({
    required this.snapshot,
    required this.starting,
    required this.recovering,
    required this.retryingPet,
    required this.hostStatus,
    required this.packages,
    required this.runtime,
    required this.error,
    required this.modError,
    required this.petError,
    required this.logError,
    required this.onStart,
    required this.onStartAndOpenSession,
    required this.onToggleOfflinePackage,
    required this.onOpenSession,
    required this.onSelectModel,
    required this.onRefreshStatus,
    required this.createInstaller,
    required this.onRetryPet,
    required this.onUseStageModelForPet,
    required this.onStopHost,
    required this.onShowLogs,
    required this.onDismissPetError,
    this.pickDirectory = getDirectoryPath,
    super.key,
  });

  final LauncherSnapshot snapshot;
  final bool starting;
  final bool recovering;
  final bool retryingPet;
  final Map<String, Object?> hostStatus;
  final List<InstalledFunctionPackage> packages;
  final Map<String, ({bool ready, String? issue})> runtime;
  final String? error;
  final String? modError;
  final String? petError;
  final String? logError;
  final VoidCallback onStart;
  final VoidCallback onStartAndOpenSession;
  final Future<void> Function(InstalledFunctionPackage package, bool enabled)
  onToggleOfflinePackage;
  final VoidCallback onOpenSession;
  final VoidCallback onSelectModel;
  final Future<void> Function() onRefreshStatus;
  final FunctionPackageInstaller? Function() createInstaller;
  final VoidCallback onRetryPet;
  final ValueChanged<String> onUseStageModelForPet;
  final VoidCallback onStopHost;
  final VoidCallback onShowLogs;
  final VoidCallback onDismissPetError;
  final Future<String?> Function() pickDirectory;

  @override
  State<LauncherHomeView> createState() => _LauncherHomeViewState();
}

class _LauncherHomeViewState extends State<LauncherHomeView> {
  _LauncherTab _tab = _LauncherTab.launchpad;
  List<String> _bundledDirs = const <String>[];
  String? _selectedDir;
  String? _workshopNotice;
  String? _workshopError;
  bool _workshopBusy = false;

  void _openWorkshop() {
    setState(() => _tab = _LauncherTab.mods);
    _refreshBundled();
  }

  void _refreshBundled() {
    final FunctionPackageInstaller? installer = widget.createInstaller();
    if (installer == null) return;
    try {
      final List<String> dirs = installer.candidateDirs();
      if (mounted) {
        setState(() => _bundledDirs = dirs);
      }
    } finally {
      installer.close();
    }
  }

  Future<void> _runWorkshop(
    Future<void> Function(FunctionPackageInstaller installer) action,
  ) async {
    if (_workshopBusy) return;
    final FunctionPackageInstaller? installer = widget.createInstaller();
    if (installer == null) return;
    setState(() {
      _workshopBusy = true;
      _workshopError = null;
      _workshopNotice = null;
    });
    try {
      await action(installer);
      if (mounted) {
        setState(() => _bundledDirs = installer.candidateDirs());
      }
    } catch (error) {
      if (mounted) setState(() => _workshopError = '$error');
    } finally {
      installer.close();
      await widget.onRefreshStatus();
      if (mounted) setState(() => _workshopBusy = false);
    }
  }

  Future<void> _togglePackage(
    InstalledFunctionPackage package,
    bool enabled,
  ) async {
    if (widget.snapshot.phase != LauncherPhase.ready) {
      if (_workshopBusy) return;
      setState(() {
        _workshopBusy = true;
        _workshopError = null;
        _workshopNotice = null;
      });
      try {
        await widget.onToggleOfflinePackage(package, enabled);
        if (mounted) {
          setState(() {
            _workshopNotice =
                '${package.name} 已${enabled ? '设为启动时启用' : '设为启动时停用'}';
          });
        }
      } finally {
        if (mounted) setState(() => _workshopBusy = false);
      }
      return;
    }
    await _runWorkshop((FunctionPackageInstaller installer) async {
      await installer.setEnabled(package, enabled);
      if (mounted) {
        setState(() {
          _workshopNotice = '${package.name} 已${enabled ? '启用' : '停用'}';
        });
      }
    });
  }

  Future<void> _uninstallPackage(InstalledFunctionPackage package) async {
    if (_workshopBusy) return;
    final bool? confirmed = await showDialog<bool>(
      context: context,
      builder: (BuildContext context) => AlertDialog(
        title: Text('卸载 ${package.name}？'),
        content: const Text('卸载会停止功能包并删除其安装目录。宿主保存的配置将保留。'),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.of(context).pop(false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.of(context).pop(true),
            child: const Text('卸载'),
          ),
        ],
      ),
    );
    if (confirmed != true || !mounted) return;
    await _runWorkshop((FunctionPackageInstaller installer) async {
      await installer.uninstall(package);
      if (mounted) setState(() => _workshopNotice = '已卸载 ${package.name}');
    });
  }

  Future<void> _pickModDirectory() async {
    if (_workshopBusy) return;
    final String? dir = await widget.pickDirectory();
    if (mounted && dir != null) {
      setState(() {
        _selectedDir = dir;
        _workshopError = null;
      });
    }
  }

  Future<void> _installDirectory(String dir, {required bool enable}) =>
      _runWorkshop((FunctionPackageInstaller installer) async {
        final FunctionPackageInstallResult result = await installer
            .installDirectory(dir, enable: enable);
        if (mounted) {
          setState(() {
            _workshopNotice = result.message;
            if (result.installed.isNotEmpty) _selectedDir = null;
          });
        }
      });

  Future<void> _installAllBundled() =>
      _runWorkshop((FunctionPackageInstaller installer) async {
        final FunctionPackageInstallResult result = await installer
            .installAll();
        if (mounted) {
          setState(() => _workshopNotice = result.message);
        }
      });

  String _manifestLabel(String dir) {
    final FunctionPackageInstaller? installer = widget.createInstaller();
    if (installer == null) return dir;
    try {
      return installer.manifestId(dir) ?? dir;
    } finally {
      installer.close();
    }
  }

  @override
  Widget build(BuildContext context) {
    final AppPalette palette = appPaletteOf(context);
    final AppColors colors = appColorsOf(context);
    final TextTheme text = Theme.of(context).textTheme;

    final bool ready = widget.snapshot.phase == LauncherPhase.ready;
    final bool hasOfflineMods = !ready && widget.packages.isNotEmpty;
    if (!ready && !hasOfflineMods && _tab == _LauncherTab.mods) {
      _tab = _LauncherTab.launchpad;
    }
    final Iterable<InstalledFunctionPackage> enabled = widget.packages.where(
      (InstalledFunctionPackage p) => p.enabled,
    );
    final int readyCount = enabled
        .where(
          (InstalledFunctionPackage p) => widget.runtime[p.id]?.ready == true,
        )
        .length;
    final InstalledFunctionPackage? pet = widget.packages
        .where((InstalledFunctionPackage p) => p.id == 'desk-pet')
        .firstOrNull;
    final String modelUrl =
        widget.hostStatus['active_model_url'] as String? ?? '';
    final String modelLabel = modelUrl.isEmpty
        ? '尚未加载模型'
        : '${widget.hostStatus['active_model_id']}';
    final List<String>? modelSegments = Uri.tryParse(modelUrl)?.pathSegments;
    final String? stageModelForPet =
        pet != null &&
            widget.runtime['desk-pet']?.issue != null &&
            modelSegments != null &&
            modelSegments.length > 1 &&
            modelSegments.first == 'models'
        ? modelSegments.skip(1).join('/')
        : null;

    final Color statusColor = widget.starting
        ? palette.warning
        : ready
        ? palette.success
        : widget.snapshot.phase == LauncherPhase.failed
        ? palette.danger
        : colors.contentMuted;

    return Scaffold(
      body: DecoratedBox(
        decoration: BoxDecoration(
          gradient: LinearGradient(
            begin: Alignment.topCenter,
            end: Alignment.bottomCenter,
            colors: <Color>[palette.surface, palette.stage],
          ),
        ),
        child: Stack(
          children: <Widget>[
            Positioned.fill(
              child: IgnorePointer(
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    gradient: RadialGradient(
                      center: const Alignment(-0.8, -0.9),
                      radius: 1.2,
                      colors: <Color>[
                        palette.accent.withValues(alpha: 0.14),
                        palette.stage.withValues(alpha: 0.0),
                      ],
                    ),
                  ),
                ),
              ),
            ),
            SafeArea(
              child: Center(
                child: ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 820),
                  child: Column(
                    children: <Widget>[
                      Padding(
                        padding: const EdgeInsets.fromLTRB(
                          Space.s6,
                          Space.s5,
                          Space.s6,
                          Space.s3,
                        ),
                        child: _TopNavBar(
                          palette: palette,
                          colors: colors,
                          text: text,
                          tab: _tab,
                          showNavTabs: ready || hasOfflineMods,
                          ready: ready,
                          starting: widget.starting,
                          statusColor: statusColor,
                          hostTitle: widget.starting
                              ? '正在连接本地宿主…'
                              : '宿主${widget.snapshot.phaseLabel}',
                          hostSubtitle: widget.snapshot.port == null
                              ? widget.snapshot.message
                              : '127.0.0.1:${widget.snapshot.port}',
                          modBadge: ready
                              ? '$readyCount/${enabled.length}'
                              : '${enabled.length}/${widget.packages.length}',
                          onSelectLaunchpad: () =>
                              setState(() => _tab = _LauncherTab.launchpad),
                          onSelectMods: _openWorkshop,
                        ),
                      ),
                      Expanded(
                        child: ListView(
                          padding: const EdgeInsets.fromLTRB(
                            Space.s6,
                            Space.s2,
                            Space.s6,
                            Space.s6,
                          ),
                          children: <Widget>[
                            if (_tab == _LauncherTab.launchpad) ...<Widget>[
                              _LaunchpadHero(
                                palette: palette,
                                colors: colors,
                                text: text,
                                phase: widget.snapshot.phase,
                                recovering: widget.recovering,
                                ready: ready,
                                starting: widget.starting,
                                onOpenSession: widget.onOpenSession,
                                onOpenWorkshop: _openWorkshop,
                                onStartHostOnly: widget.onStart,
                                onStartAndOpenSession:
                                    widget.onStartAndOpenSession,
                              ),
                              if (widget.error case final String msg?) ...<Widget>[
                                const SizedBox(height: Space.s4),
                                _AlertBanner(
                                  palette: palette,
                                  colors: colors,
                                  text: text,
                                  message: msg,
                                  isError: true,
                                ),
                              ],
                              if (widget.modError case final String msg?) ...<Widget>[
                                const SizedBox(height: Space.s3),
                                _AlertBanner(
                                  palette: palette,
                                  colors: colors,
                                  text: text,
                                  message: msg,
                                  isError: true,
                                ),
                              ],
                              if (widget.petError case final String msg?) ...<Widget>[
                                const SizedBox(height: Space.s3),
                                _AlertBanner(
                                  palette: palette,
                                  colors: colors,
                                  text: text,
                                  message: msg,
                                  isError: true,
                                  onDismiss: widget.onDismissPetError,
                                  dismissTooltip: '关闭桌宠错误提示',
                                ),
                              ],
                              if (widget.logError case final String msg?) ...<Widget>[
                                const SizedBox(height: Space.s3),
                                _AlertBanner(
                                  palette: palette,
                                  colors: colors,
                                  text: text,
                                  message: msg,
                                  isError: true,
                                ),
                              ],
                              if (ready) ...<Widget>[
                                const SizedBox(height: Space.s4),
                                LayoutBuilder(
                                  builder:
                                      (
                                        BuildContext context,
                                        BoxConstraints constraints,
                                      ) {
                                        final Widget modelCard =
                                            _StageModelCard(
                                              palette: palette,
                                              colors: colors,
                                              text: text,
                                              hasModel: modelUrl.isNotEmpty,
                                              modelLabel: modelLabel,
                                              onSelectModel:
                                                  widget.onSelectModel,
                                            );
                                        final Widget modsCard =
                                            _PackagesOverviewCard(
                                              palette: palette,
                                              colors: colors,
                                              text: text,
                                              ready: true,
                                              packages: widget.packages,
                                              runtime: widget.runtime,
                                              readyCount: readyCount,
                                              enabledCount: enabled.length,
                                              busy: _workshopBusy,
                                              onToggle: (pkg, val) => unawaited(
                                                _togglePackage(pkg, val),
                                              ),
                                              onOpenWorkshop: _openWorkshop,
                                            );
                                        if (Breakpoints.sizeClassOf(
                                              constraints.maxWidth,
                                            ) !=
                                            SizeClass.compact) {
                                          return Row(
                                            crossAxisAlignment:
                                                CrossAxisAlignment.start,
                                            children: <Widget>[
                                              Expanded(
                                                flex: 5,
                                                child: modelCard,
                                              ),
                                              const SizedBox(width: Space.s4),
                                              Expanded(
                                                flex: 7,
                                                child: modsCard,
                                              ),
                                            ],
                                          );
                                        }
                                        return Column(
                                          crossAxisAlignment:
                                              CrossAxisAlignment.stretch,
                                          children: <Widget>[
                                            modelCard,
                                            const SizedBox(height: Space.s4),
                                            modsCard,
                                          ],
                                        );
                                      },
                                ),
                              ] else if (hasOfflineMods) ...<Widget>[
                                const SizedBox(height: Space.s4),
                                _PackagesOverviewCard(
                                  palette: palette,
                                  colors: colors,
                                  text: text,
                                  ready: false,
                                  packages: widget.packages,
                                  runtime: widget.runtime,
                                  readyCount: readyCount,
                                  enabledCount: enabled.length,
                                  busy: _workshopBusy,
                                  onToggle: (pkg, val) =>
                                      unawaited(_togglePackage(pkg, val)),
                                  onOpenWorkshop: _openWorkshop,
                                ),
                              ],
                            ] else ...<Widget>[
                              _ModWorkshopView(
                                palette: palette,
                                colors: colors,
                                text: text,
                                ready: ready,
                                packages: widget.packages,
                                runtime: widget.runtime,
                                bundledDirs: _bundledDirs,
                                selectedDir: _selectedDir,
                                notice: _workshopNotice,
                                error: _workshopError,
                                busy: _workshopBusy,
                                readyCount: readyCount,
                                enabledCount: enabled.length,
                                manifestLabel: _manifestLabel,
                                onToggle: (pkg, val) =>
                                    unawaited(_togglePackage(pkg, val)),
                                onUninstall: (pkg) =>
                                    unawaited(_uninstallPackage(pkg)),
                                onSelectBundled: (String? dir) =>
                                    setState(() => _selectedDir = dir),
                                onPickDir: () => unawaited(_pickModDirectory()),
                                onInstallSelected: (bool enable) {
                                  final String? dir = _selectedDir;
                                  if (dir != null) {
                                    unawaited(
                                      _installDirectory(dir, enable: enable),
                                    );
                                  }
                                },
                                onInstallAll: () =>
                                    unawaited(_installAllBundled()),
                                onRefresh: () => _runWorkshop((_) async {}),
                              ),
                            ],
                          ],
                        ),
                      ),
                      Padding(
                        padding: const EdgeInsets.fromLTRB(
                          Space.s6,
                          Space.s2,
                          Space.s6,
                          Space.s4,
                        ),
                        child: _FooterActionsBar(
                          palette: palette,
                          colors: colors,
                          ready: ready,
                          recovering: widget.recovering,
                          retryingPet: widget.retryingPet,
                          pet: pet,
                          petReady: widget.runtime['desk-pet']?.ready == true,
                          stageModelForPet: stageModelForPet,
                          onRetryPet: widget.onRetryPet,
                          onUseStageModelForPet: widget.onUseStageModelForPet,
                          onStopHost: widget.onStopHost,
                          onShowLogs: widget.onShowLogs,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _TopNavBar extends StatelessWidget {
  const _TopNavBar({
    required this.palette,
    required this.colors,
    required this.text,
    required this.tab,
    required this.showNavTabs,
    required this.ready,
    required this.starting,
    required this.statusColor,
    required this.hostTitle,
    required this.hostSubtitle,
    required this.modBadge,
    required this.onSelectLaunchpad,
    required this.onSelectMods,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final _LauncherTab tab;
  final bool showNavTabs;
  final bool ready;
  final bool starting;
  final Color statusColor;
  final String hostTitle;
  final String hostSubtitle;
  final String modBadge;
  final VoidCallback onSelectLaunchpad;
  final VoidCallback onSelectMods;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.symmetric(
        horizontal: Space.s4,
        vertical: Space.s3,
      ),
      decoration: BoxDecoration(
        color: palette.raised,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
        border: Border.all(color: palette.line),
      ),
      child: Wrap(
        spacing: Space.s3,
        runSpacing: Space.s2,
        alignment: WrapAlignment.spaceBetween,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: <Widget>[
          Row(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              _AppIconBadge(palette: palette, colors: colors, size: 36),
              const SizedBox(width: Space.s3),
              Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Row(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      Text('Live2D-Ai', style: text.titleMedium),
                      const SizedBox(width: Space.s2),
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: Space.s2,
                          vertical: Space.s1,
                        ),
                        decoration: BoxDecoration(
                          color: palette.surfaceAlt,
                          borderRadius: BorderRadius.circular(
                            colors.radius(AppRadius.pill),
                          ),
                          border: Border.all(color: palette.line),
                        ),
                        child: Text(
                          '0.8.0-rc.8',
                          style: text.labelSmall?.merge(kAppCodeFont),
                        ),
                      ),
                    ],
                  ),
                  Text(
                    hostSubtitle,
                    style: text.labelSmall
                        ?.copyWith(color: colors.contentMuted)
                        .merge(kAppCodeFont),
                  ),
                ],
              ),
            ],
          ),
          if (showNavTabs)
            Container(
              padding: const EdgeInsets.all(Space.s1),
              decoration: BoxDecoration(
                color: palette.surface,
                borderRadius: BorderRadius.circular(
                  colors.radius(AppRadius.pill),
                ),
                border: Border.all(color: palette.line),
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  _NavTabButton(
                    palette: palette,
                    colors: colors,
                    text: text,
                    icon: Icons.rocket_launch_outlined,
                    label: '启动台',
                    selected: tab == _LauncherTab.launchpad,
                    onTap: onSelectLaunchpad,
                  ),
                  const SizedBox(width: Space.s1),
                  _NavTabButton(
                    palette: palette,
                    colors: colors,
                    text: text,
                    icon: Icons.extension_outlined,
                    label: 'Mod 工坊',
                    badge: modBadge,
                    selected: tab == _LauncherTab.mods,
                    onTap: onSelectMods,
                  ),
                ],
              ),
            ),
          Container(
            padding: const EdgeInsets.symmetric(
              horizontal: Space.s3,
              vertical: Space.s1,
            ),
            decoration: BoxDecoration(
              color: statusColor.withValues(alpha: 0.14),
              borderRadius: BorderRadius.circular(
                colors.radius(AppRadius.pill),
              ),
              border: Border.all(color: statusColor.withValues(alpha: 0.42)),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Container(
                  width: Space.s2,
                  height: Space.s2,
                  decoration: BoxDecoration(
                    color: statusColor,
                    shape: BoxShape.circle,
                  ),
                ),
                const SizedBox(width: Space.s2),
                Text(hostTitle, style: text.labelMedium),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class _NavTabButton extends StatelessWidget {
  const _NavTabButton({
    required this.palette,
    required this.colors,
    required this.text,
    required this.icon,
    required this.label,
    required this.selected,
    required this.onTap,
    this.badge,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final IconData icon;
  final String label;
  final String? badge;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final BorderRadius radius = BorderRadius.circular(
      colors.radius(AppRadius.pill),
    );
    return Material(
      color: selected ? palette.accent : Colors.transparent,
      borderRadius: radius,
      child: InkWell(
        borderRadius: radius,
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(
            horizontal: Space.s3,
            vertical: Space.s2,
          ),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Icon(
                icon,
                size: 16,
                color: selected ? palette.onAccent : colors.contentMuted,
              ),
              const SizedBox(width: Space.s2),
              Text(
                label,
                style: text.labelMedium?.copyWith(
                  color: selected ? palette.onAccent : palette.ink,
                ),
              ),
              if (badge != null) ...<Widget>[
                const SizedBox(width: Space.s2),
                Text(
                  badge!,
                  style: text.labelSmall
                      ?.copyWith(
                        color: selected
                            ? palette.onAccent.withValues(alpha: 0.85)
                            : colors.contentMuted,
                      )
                      .merge(kAppCodeFont),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

class _LaunchpadHero extends StatelessWidget {
  const _LaunchpadHero({
    required this.palette,
    required this.colors,
    required this.text,
    required this.phase,
    required this.recovering,
    required this.ready,
    required this.starting,
    required this.onOpenSession,
    required this.onOpenWorkshop,
    required this.onStartHostOnly,
    required this.onStartAndOpenSession,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final LauncherPhase phase;
  final bool recovering;
  final bool ready;
  final bool starting;
  final VoidCallback onOpenSession;
  final VoidCallback onOpenWorkshop;
  final VoidCallback onStartHostOnly;
  final VoidCallback onStartAndOpenSession;

  @override
  Widget build(BuildContext context) {
    final BorderRadius cardRadius = BorderRadius.circular(
      colors.radius(AppRadius.lg),
    );
    return Container(
      decoration: BoxDecoration(
        color: palette.raised,
        borderRadius: cardRadius,
        border: Border.all(color: palette.line),
        boxShadow: appRaisedShadow(palette),
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.all(Space.s5),
            child: Wrap(
              spacing: Space.s4,
              runSpacing: Space.s4,
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: <Widget>[
                Row(
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    _AppIconBadge(palette: palette, colors: colors, size: 72),
                    const SizedBox(width: Space.s4),
                    ConstrainedBox(
                      constraints: const BoxConstraints(maxWidth: 360),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Text('独立 Mod 桌面启动台', style: text.titleLarge),
                          const SizedBox(height: Space.s1),
                          Text(
                            '本体最小闭环驱动舞台与对话，桌宠、记忆、角色卡等协议 2 Mod 按需热装热切。',
                            style: text.bodySmall?.copyWith(
                              color: colors.contentMuted,
                            ),
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
                Wrap(
                  spacing: Space.s2,
                  runSpacing: Space.s2,
                  children: <Widget>[
                    if (ready) ...<Widget>[
                      FilledButton(
                        onPressed: onOpenSession,
                        child: const Text('开始对话'),
                      ),
                      OutlinedButton(
                        onPressed: onOpenWorkshop,
                        child: const Text('管理功能包'),
                      ),
                    ] else if (!starting &&
                        !recovering &&
                        phase == LauncherPhase.idle) ...<Widget>[
                      FilledButton(
                        onPressed: onStartAndOpenSession,
                        child: const Text('启动并开始对话'),
                      ),
                      OutlinedButton(
                        onPressed: onStartHostOnly,
                        child: const Text('仅启动宿主'),
                      ),
                    ] else if (!starting)
                      FilledButton(
                        onPressed: onStartHostOnly,
                        child: const Text('重试'),
                      ),
                  ],
                ),
              ],
            ),
          ),
          if (starting)
            LinearProgressIndicator(
              minHeight: 3,
              backgroundColor: palette.surfaceAlt,
              valueColor: AlwaysStoppedAnimation<Color>(palette.accent),
            ),
        ],
      ),
    );
  }
}

class _AppIconBadge extends StatelessWidget {
  const _AppIconBadge({
    required this.palette,
    required this.colors,
    required this.size,
  });

  final AppPalette palette;
  final AppColors colors;
  final double size;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: palette.surfaceAlt,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
        border: Border.all(color: palette.accent.withValues(alpha: 0.35)),
      ),
      clipBehavior: Clip.antiAlias,
      child: Image.asset(
        'assets/icons/app_icon.png',
        width: size,
        height: size,
        fit: BoxFit.cover,
        errorBuilder: (BuildContext _, Object _, StackTrace? _) => Icon(
          Icons.auto_awesome,
          color: palette.accent,
          size: size * 0.48,
        ),
      ),
    );
  }
}

class _StageModelCard extends StatelessWidget {
  const _StageModelCard({
    required this.palette,
    required this.colors,
    required this.text,
    required this.hasModel,
    required this.modelLabel,
    required this.onSelectModel,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final bool hasModel;
  final String modelLabel;
  final VoidCallback onSelectModel;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.all(Space.s4),
      decoration: BoxDecoration(
        color: palette.surface,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
        border: Border.all(color: palette.line),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Row(
            children: <Widget>[
              Container(
                width: 40,
                height: 40,
                decoration: BoxDecoration(
                  color: palette.surfaceAlt,
                  borderRadius: BorderRadius.circular(
                    colors.radius(AppRadius.md),
                  ),
                  border: Border.all(color: palette.line),
                ),
                child: Icon(
                  Icons.face_retouching_natural,
                  color: hasModel ? palette.accent : colors.contentMuted,
                  size: 20,
                ),
              ),
              const SizedBox(width: Space.s3),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text('舞台模型', style: text.titleSmall),
                    const SizedBox(height: Space.s1),
                    Text(
                      modelLabel,
                      style: text.bodySmall?.copyWith(
                        color: colors.contentMuted,
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
          const SizedBox(height: Space.s3),
          Align(
            alignment: Alignment.centerRight,
            child: TextButton(
              onPressed: onSelectModel,
              child: const Text('选择模型'),
            ),
          ),
        ],
      ),
    );
  }
}

class _PackagesOverviewCard extends StatelessWidget {
  const _PackagesOverviewCard({
    required this.palette,
    required this.colors,
    required this.text,
    required this.ready,
    required this.packages,
    required this.runtime,
    required this.readyCount,
    required this.enabledCount,
    required this.busy,
    required this.onToggle,
    required this.onOpenWorkshop,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final bool ready;
  final List<InstalledFunctionPackage> packages;
  final Map<String, ({bool ready, String? issue})> runtime;
  final int readyCount;
  final int enabledCount;
  final bool busy;
  final void Function(InstalledFunctionPackage pkg, bool enabled) onToggle;
  final VoidCallback onOpenWorkshop;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.all(Space.s4),
      decoration: BoxDecoration(
        color: palette.surface,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
        border: Border.all(color: palette.line),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Row(
            children: <Widget>[
              Icon(Icons.extension_outlined, color: palette.accent, size: 18),
              const SizedBox(width: Space.s2),
              Expanded(
                child: Text(
                  ready
                      ? '功能包 $readyCount / $enabledCount 已就绪'
                      : '启动前勾选功能包（已选 $enabledCount / ${packages.length}）',
                  style: text.titleSmall,
                ),
              ),
              TextButton(
                onPressed: onOpenWorkshop,
                child: const Text('进入工坊'),
              ),
            ],
          ),
          if (packages.isEmpty)
            Padding(
              padding: const EdgeInsets.only(top: Space.s2),
              child: Text(
                '尚未安装功能包，可进入「Mod 工坊」一键安装随附 6 个协议 2 功能包。',
                style: text.bodySmall?.copyWith(color: colors.contentMuted),
              ),
            )
          else ...<Widget>[
            const SizedBox(height: Space.s2),
            for (final InstalledFunctionPackage pkg in packages)
              _InlinePackageRow(
                palette: palette,
                colors: colors,
                text: text,
                hostReady: ready,
                package: pkg,
                status: runtime[pkg.id],
                busy: busy,
                onToggle: (bool enabled) => onToggle(pkg, enabled),
              ),
          ],
        ],
      ),
    );
  }
}

class _InlinePackageRow extends StatelessWidget {
  const _InlinePackageRow({
    required this.palette,
    required this.colors,
    required this.text,
    required this.hostReady,
    required this.package,
    required this.status,
    required this.busy,
    required this.onToggle,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final bool hostReady;
  final InstalledFunctionPackage package;
  final ({bool ready, String? issue})? status;
  final bool busy;
  final ValueChanged<bool> onToggle;

  @override
  Widget build(BuildContext context) {
    final String? issue = status?.issue ?? package.reason;
    final bool isReady = package.enabled && status?.ready == true;
    final String subtitle =
        issue ??
        (!package.enabled
            ? '已停用'
            : !hostReady
            ? '启动时将自动加载'
            : isReady
            ? '已就绪'
            : '正在等待功能就绪');
    final Color dotColor = issue != null
        ? palette.danger
        : !package.enabled
        ? colors.contentMuted
        : !hostReady
        ? palette.accent
        : isReady
        ? palette.success
        : palette.warning;

    return Padding(
      padding: const EdgeInsets.only(top: Space.s2),
      child: Container(
        padding: const EdgeInsets.symmetric(
          horizontal: Space.s3,
          vertical: Space.s2,
        ),
        decoration: BoxDecoration(
          color: palette.surfaceAlt,
          borderRadius: BorderRadius.circular(colors.radius(AppRadius.md)),
          border: Border.all(
            color: issue != null ? palette.dangerBorder : palette.line,
          ),
        ),
        child: Row(
          children: <Widget>[
            Icon(_iconForMod(package.id), color: dotColor, size: 18),
            const SizedBox(width: Space.s2),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  Text(package.name, style: text.labelLarge),
                  Text(
                    subtitle,
                    style: text.bodySmall?.copyWith(
                      color: issue != null
                          ? palette.danger
                          : colors.contentMuted,
                    ),
                  ),
                ],
              ),
            ),
            Switch(
              value: package.enabled,
              onChanged: !busy && (package.selectable || package.enabled)
                  ? onToggle
                  : null,
            ),
          ],
        ),
      ),
    );
  }
}

class _ModWorkshopView extends StatelessWidget {
  const _ModWorkshopView({
    required this.palette,
    required this.colors,
    required this.text,
    required this.ready,
    required this.packages,
    required this.runtime,
    required this.bundledDirs,
    required this.selectedDir,
    required this.notice,
    required this.error,
    required this.busy,
    required this.readyCount,
    required this.enabledCount,
    required this.manifestLabel,
    required this.onToggle,
    required this.onUninstall,
    required this.onSelectBundled,
    required this.onPickDir,
    required this.onInstallSelected,
    required this.onInstallAll,
    required this.onRefresh,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final bool ready;
  final List<InstalledFunctionPackage> packages;
  final Map<String, ({bool ready, String? issue})> runtime;
  final List<String> bundledDirs;
  final String? selectedDir;
  final String? notice;
  final String? error;
  final bool busy;
  final int readyCount;
  final int enabledCount;
  final String Function(String dir) manifestLabel;
  final void Function(InstalledFunctionPackage pkg, bool enabled) onToggle;
  final void Function(InstalledFunctionPackage pkg) onUninstall;
  final ValueChanged<String?> onSelectBundled;
  final VoidCallback onPickDir;
  final ValueChanged<bool> onInstallSelected;
  final VoidCallback onInstallAll;
  final VoidCallback onRefresh;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        Container(
          padding: const EdgeInsets.all(Space.s4),
          decoration: BoxDecoration(
            color: palette.raised,
            borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
            border: Border.all(color: palette.line),
            boxShadow: appRaisedShadow(palette),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Row(
                children: <Widget>[
                  Icon(
                    Icons.extension_outlined,
                    color: palette.accent,
                    size: 20,
                  ),
                  const SizedBox(width: Space.s2),
                  Expanded(
                    child: Text(
                      ready
                          ? '功能包 $readyCount / $enabledCount 已就绪'
                          : '启动前勾选功能包（已选 $enabledCount / ${packages.length}）',
                      style: text.titleMedium,
                    ),
                  ),
                  TextButton(
                    onPressed: busy ? null : onRefresh,
                    child: const Text('刷新'),
                  ),
                ],
              ),
              if (busy) ...<Widget>[
                const SizedBox(height: Space.s2),
                LinearProgressIndicator(
                  minHeight: 3,
                  backgroundColor: palette.surfaceAlt,
                  valueColor: AlwaysStoppedAnimation<Color>(palette.accent),
                ),
              ],
              if (notice != null) ...<Widget>[
                const SizedBox(height: Space.s3),
                _AlertBanner(
                  palette: palette,
                  colors: colors,
                  text: text,
                  message: notice!,
                  isError: false,
                ),
              ],
              if (error != null) ...<Widget>[
                const SizedBox(height: Space.s3),
                _AlertBanner(
                  palette: palette,
                  colors: colors,
                  text: text,
                  message: error!,
                  isError: true,
                ),
              ],
              const SizedBox(height: Space.s3),
              if (packages.isEmpty)
                Text(
                  '尚未安装功能包',
                  style: text.bodyMedium?.copyWith(color: colors.contentMuted),
                )
              else
                for (final InstalledFunctionPackage pkg in packages)
                  Padding(
                    padding: const EdgeInsets.only(bottom: Space.s2),
                    child: _WorkshopModTile(
                      palette: palette,
                      colors: colors,
                      text: text,
                      hostReady: ready,
                      package: pkg,
                      status: runtime[pkg.id],
                      busy: busy,
                      onToggle: (bool enabled) => onToggle(pkg, enabled),
                      onUninstall: () => onUninstall(pkg),
                    ),
                  ),
            ],
          ),
        ),
        const SizedBox(height: Space.s4),
        if (ready)
          Container(
          padding: const EdgeInsets.all(Space.s4),
          decoration: BoxDecoration(
            color: palette.surface,
            borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
            border: Border.all(color: palette.line),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Text('安装或导入独立 Mod', style: text.titleSmall),
              const SizedBox(height: Space.s1),
              Text(
                '选择含 mod.toml 的已解压目录或随附功能包。安装并启用会运行其中的进程，请确认来源可信。',
                style: text.bodySmall?.copyWith(color: colors.contentMuted),
              ),
              const SizedBox(height: Space.s3),
              if (bundledDirs.isNotEmpty) ...<Widget>[
                DropdownButton<String>(
                  isExpanded: true,
                  hint: const Text('选择一个随附功能包'),
                  value: bundledDirs.contains(selectedDir) ? selectedDir : null,
                  items: <DropdownMenuItem<String>>[
                    for (final String dir in bundledDirs)
                      DropdownMenuItem<String>(
                        value: dir,
                        child: Text(manifestLabel(dir)),
                      ),
                  ],
                  onChanged: busy ? null : onSelectBundled,
                ),
                const SizedBox(height: Space.s2),
              ],
              if (selectedDir != null) ...<Widget>[
                SelectableText(selectedDir!, style: kAppCodeFont),
                const SizedBox(height: Space.s2),
              ],
              Wrap(
                spacing: Space.s2,
                runSpacing: Space.s2,
                children: <Widget>[
                  OutlinedButton(
                    onPressed: busy ? null : onPickDir,
                    child: const Text('选择功能包目录'),
                  ),
                  if (selectedDir != null)
                    OutlinedButton(
                      onPressed: busy ? null : () => onInstallSelected(false),
                      child: const Text('仅安装'),
                    ),
                  if (selectedDir != null)
                    FilledButton(
                      onPressed: busy ? null : () => onInstallSelected(true),
                      child: const Text('安装并启用'),
                    ),
                  TextButton(
                    onPressed: busy ? null : onInstallAll,
                    child: const Text('安装随附功能包'),
                  ),
                ],
              ),
            ],
          ),
        ),
      ],
    );
  }
}

class _WorkshopModTile extends StatelessWidget {
  const _WorkshopModTile({
    required this.palette,
    required this.colors,
    required this.text,
    required this.hostReady,
    required this.package,
    required this.status,
    required this.busy,
    required this.onToggle,
    required this.onUninstall,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final bool hostReady;
  final InstalledFunctionPackage package;
  final ({bool ready, String? issue})? status;
  final bool busy;
  final ValueChanged<bool> onToggle;
  final VoidCallback onUninstall;

  @override
  Widget build(BuildContext context) {
    final String? issue = status?.issue ?? package.reason;
    final bool isReady = package.enabled && status?.ready == true;
    final String statusText =
        issue ??
        (!package.enabled
            ? '已停用'
            : !hostReady
            ? '启动时将自动加载'
            : isReady
            ? '已就绪'
            : '正在等待功能就绪');
    final Color statusColor = issue != null
        ? palette.danger
        : !package.enabled
        ? colors.contentMuted
        : !hostReady
        ? palette.accent
        : isReady
        ? palette.success
        : palette.warning;

    return Container(
      padding: const EdgeInsets.all(Space.s3),
      decoration: BoxDecoration(
        color: palette.surfaceAlt,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.md)),
        border: Border.all(
          color: issue != null ? palette.dangerBorder : palette.line,
        ),
      ),
      child: Row(
        children: <Widget>[
          Container(
            width: 40,
            height: 40,
            decoration: BoxDecoration(
              color: palette.surface,
              borderRadius: BorderRadius.circular(colors.radius(AppRadius.md)),
              border: Border.all(color: palette.line),
            ),
            child: Icon(_iconForMod(package.id), color: statusColor, size: 20),
          ),
          const SizedBox(width: Space.s3),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Wrap(
                  spacing: Space.s2,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: <Widget>[
                    Text(
                      package.name.isEmpty ? package.id : package.name,
                      style: text.titleSmall,
                    ),
                    Text(
                      <String>[
                        package.id,
                        if (package.version.isNotEmpty) 'v${package.version}',
                      ].join(' · '),
                      style: text.labelSmall
                          ?.copyWith(color: colors.contentMuted)
                          .merge(kAppCodeFont),
                    ),
                  ],
                ),
                const SizedBox(height: Space.s1),
                Text(
                  statusText,
                  style: text.bodySmall?.copyWith(
                    color: issue != null ? palette.danger : colors.contentMuted,
                  ),
                ),
              ],
            ),
          ),
          if (package.canUninstall)
            TextButton(
              onPressed: busy ? null : onUninstall,
              child: const Text('卸载'),
            ),
          Switch(
            value: package.enabled,
            onChanged: !busy && (package.selectable || package.enabled)
                ? onToggle
                : null,
          ),
        ],
      ),
    );
  }
}

class _AlertBanner extends StatelessWidget {
  const _AlertBanner({
    required this.palette,
    required this.colors,
    required this.text,
    required this.message,
    required this.isError,
    this.onDismiss,
    this.dismissTooltip,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final String message;
  final bool isError;
  final VoidCallback? onDismiss;
  final String? dismissTooltip;

  @override
  Widget build(BuildContext context) {
    final Color accent = isError ? palette.danger : palette.success;
    return Container(
      padding: const EdgeInsets.symmetric(
        horizontal: Space.s4,
        vertical: Space.s3,
      ),
      decoration: BoxDecoration(
        color: isError
            ? palette.dangerSurface
            : palette.success.withValues(alpha: 0.12),
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.md)),
        border: Border.all(
          color: isError
              ? palette.dangerBorder
              : palette.success.withValues(alpha: 0.4),
        ),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Icon(
            isError ? Icons.error_outline : Icons.check_circle_outline,
            color: accent,
            size: 18,
          ),
          const SizedBox(width: Space.s3),
          Expanded(
            child: SelectableText(
              message,
              style: text.bodySmall?.copyWith(color: accent),
            ),
          ),
          if (onDismiss != null)
            IconButton(
              tooltip: dismissTooltip,
              icon: Icon(Icons.close, color: accent, size: 18),
              onPressed: onDismiss,
            ),
        ],
      ),
    );
  }
}

class _FooterActionsBar extends StatelessWidget {
  const _FooterActionsBar({
    required this.palette,
    required this.colors,
    required this.ready,
    required this.recovering,
    required this.retryingPet,
    required this.pet,
    required this.petReady,
    required this.stageModelForPet,
    required this.onRetryPet,
    required this.onUseStageModelForPet,
    required this.onStopHost,
    required this.onShowLogs,
  });

  final AppPalette palette;
  final AppColors colors;
  final bool ready;
  final bool recovering;
  final bool retryingPet;
  final InstalledFunctionPackage? pet;
  final bool petReady;
  final String? stageModelForPet;
  final VoidCallback onRetryPet;
  final ValueChanged<String> onUseStageModelForPet;
  final VoidCallback onStopHost;
  final VoidCallback onShowLogs;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.symmetric(
        horizontal: Space.s4,
        vertical: Space.s3,
      ),
      decoration: BoxDecoration(
        color: palette.surface,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
        border: Border.all(color: palette.line),
      ),
      child: Wrap(
        spacing: Space.s2,
        runSpacing: Space.s2,
        alignment: WrapAlignment.spaceBetween,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: <Widget>[
          if (ready && pet != null && !petReady)
            OutlinedButton(
              onPressed: retryingPet ? null : onRetryPet,
              child: Text(!pet!.enabled ? '打开桌宠' : '重试桌宠'),
            ),
          if (ready && stageModelForPet != null)
            OutlinedButton(
              onPressed: retryingPet
                  ? null
                  : () => onUseStageModelForPet(stageModelForPet!),
              child: const Text('桌宠使用舞台模型'),
            ),
          if (ready || recovering)
            TextButton(onPressed: onStopHost, child: const Text('停止宿主')),
          TextButton(onPressed: onShowLogs, child: const Text('打开日志目录')),
        ],
      ),
    );
  }
}

IconData _iconForMod(String id) {
  switch (id) {
    case 'desk-pet':
      return Icons.pets_outlined;
    case 'memory':
      return Icons.psychology_outlined;
    case 'persona':
      return Icons.badge_outlined;
    case 'voice-input':
      return Icons.mic_none_outlined;
    case 'external-input':
      return Icons.hub_outlined;
    case 'a2a':
      return Icons.sync_alt_outlined;
    default:
      return Icons.extension_outlined;
  }
}
