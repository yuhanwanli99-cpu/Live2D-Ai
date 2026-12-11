/// 类 PCL2 风格独立 Mod 启动器（左侧导航与启动卡 + 右侧内容区，严格使用设计令牌）。
library;

import 'dart:async';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';

import '../design/breakpoints.dart';
import '../design/tokens.dart';
import '../ui/theme.dart';
import 'function_packages.dart';
import 'phase.dart';

/// 启动模式：单形象运行，避免主窗口舞台与桌宠同时渲染占两份显存/内存。
enum LauncherLaunchMode {
  /// 主窗口舞台 + 对话（启动时自动停用 desk-pet，只占一份渲染资源）。
  mainWindow,

  /// 透明桌面桌宠模式（启动时自动启用 desk-pet，不打开重复的主舞台窗口）。
  deskPetOnly,
}

enum _PclPage { launch, mods, install, info }

class LauncherHomeView extends StatefulWidget {
  const LauncherHomeView({
    required this.snapshot,
    required this.starting,
    required this.recovering,
    required this.retryingPet,
    required this.launchMode,
    required this.hostStatus,
    required this.packages,
    required this.runtime,
    required this.error,
    required this.modError,
    required this.petError,
    required this.logError,
    required this.onLaunchModeChanged,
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
  final LauncherLaunchMode launchMode;
  final Map<String, Object?> hostStatus;
  final List<InstalledFunctionPackage> packages;
  final Map<String, ({bool ready, String? issue})> runtime;
  final String? error;
  final String? modError;
  final String? petError;
  final String? logError;
  final ValueChanged<LauncherLaunchMode> onLaunchModeChanged;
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
  _PclPage _page = _PclPage.launch;
  List<String> _bundledDirs = const <String>[];
  String? _selectedDir;
  String? _workshopNotice;
  String? _workshopError;
  bool _workshopBusy = false;
  final _scaffold = GlobalKey<ScaffoldState>();
  final _navigationFocus = FocusNode();

  @override
  void dispose() {
    _navigationFocus.dispose();
    super.dispose();
  }

  void _switchPage(_PclPage page) {
    _scaffold.currentState?.closeDrawer();
    setState(() => _page = page);
    if (page == _PclPage.install || page == _PclPage.mods) {
      _refreshBundled();
    }
  }

  void _refreshBundled() {
    final FunctionPackageInstaller? installer = widget.createInstaller();
    if (installer == null) return;
    try {
      final List<String> dirs = installer.candidateDirs();
      if (mounted) setState(() => _bundledDirs = dirs);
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
      } catch (error) {
        if (mounted) setState(() => _workshopError = '保存功能包开关失败：$error');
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

  Future<void> _installAllBundled() => _runWorkshop((
    FunctionPackageInstaller installer,
  ) async {
    final FunctionPackageInstallResult result = await installer.installAll();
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

    final Widget actions = Padding(
      padding: const EdgeInsets.all(Space.s3),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          if (!widget.starting && !widget.recovering) ...<Widget>[
            _LaunchModeSelector(
              palette: palette,
              colors: colors,
              text: text,
              mode: widget.launchMode,
              onChanged: widget.onLaunchModeChanged,
            ),
            const SizedBox(height: Space.s2),
          ],
          if (ready) ...<Widget>[
            FilledButton(
              onPressed: widget.onOpenSession,
              child: const Text('开始对话'),
            ),
            const SizedBox(height: Space.s2),
            OutlinedButton(
              onPressed: () => _switchPage(_PclPage.mods),
              child: const Text('管理功能包'),
            ),
          ] else if (!widget.starting &&
              !widget.recovering &&
              widget.snapshot.phase == LauncherPhase.idle) ...<Widget>[
            FilledButton(
              onPressed: widget.launchMode == LauncherLaunchMode.mainWindow
                  ? widget.onStartAndOpenSession
                  : widget.onStart,
              child: Text(
                widget.launchMode == LauncherLaunchMode.mainWindow
                    ? '启动并开始对话'
                    : '启动纯桌宠模式',
              ),
            ),
            const SizedBox(height: Space.s2),
            OutlinedButton(
              onPressed: widget.onStart,
              child: const Text('仅启动宿主'),
            ),
          ] else if (!widget.starting) ...<Widget>[
            FilledButton(onPressed: widget.onStart, child: const Text('重试')),
          ],
          const SizedBox(height: Space.s2),
          Row(
            children: <Widget>[
              if (ready || widget.recovering)
                Expanded(
                  child: TextButton(
                    onPressed: widget.onStopHost,
                    child: const Text('停止宿主'),
                  ),
                ),
              Expanded(
                child: TextButton(
                  onPressed: widget.onShowLogs,
                  child: const Text('打开日志目录'),
                ),
              ),
            ],
          ),
        ],
      ),
    );

    Widget sidebar({Widget? footer}) => _PclSidebar(
      palette: palette,
      colors: colors,
      text: text,
      page: _page,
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
      onSelectPage: _switchPage,
      actions: footer,
    );

    Widget content({Widget? topActions}) => _PclContentStage(
      palette: palette,
      colors: colors,
      text: text,
      page: _page,
      ready: ready,
      starting: widget.starting,
      retryingPet: widget.retryingPet,
      launchMode: widget.launchMode,
      hasModel: modelUrl.isNotEmpty,
      modelLabel: modelLabel,
      packages: widget.packages,
      runtime: widget.runtime,
      readyCount: readyCount,
      enabledCount: enabled.length,
      pet: pet,
      petReady: widget.runtime['desk-pet']?.ready == true,
      stageModelForPet: stageModelForPet,
      error: widget.error,
      modError: widget.modError,
      petError: widget.petError,
      logError: widget.logError,
      bundledDirs: _bundledDirs,
      selectedDir: _selectedDir,
      workshopNotice: _workshopNotice,
      workshopError: _workshopError,
      workshopBusy: _workshopBusy,
      snapshot: widget.snapshot,
      hostStatus: widget.hostStatus,
      manifestLabel: _manifestLabel,
      onOpenModsPage: () => _switchPage(_PclPage.mods),
      onSelectModel: widget.onSelectModel,
      onTogglePackage: (pkg, val) => unawaited(_togglePackage(pkg, val)),
      onUninstallPackage: (pkg) => unawaited(_uninstallPackage(pkg)),
      onRetryPet: widget.onRetryPet,
      onUseStageModelForPet: widget.onUseStageModelForPet,
      onDismissPetError: widget.onDismissPetError,
      onSelectBundled: (String? dir) => setState(() => _selectedDir = dir),
      onPickDir: () => unawaited(_pickModDirectory()),
      onInstallSelected: (bool enable) {
        final String? dir = _selectedDir;
        if (dir != null) unawaited(_installDirectory(dir, enable: enable));
      },
      onInstallAll: () => unawaited(_installAllBundled()),
      topActions: topActions,
      onRefreshWorkshop: () => _runWorkshop((_) async {}),
    );

    return LayoutBuilder(
      builder: (context, constraints) {
        final wide =
            Breakpoints.sizeClassOf(constraints.maxWidth) != SizeClass.compact;
        return Scaffold(
          key: _scaffold,
          drawer: wide
              ? null
              : Drawer(
                  child: SafeArea(child: FocusTraversalGroup(child: sidebar())),
                ),
          onDrawerChanged: (open) {
            if (!open && !wide && mounted) _navigationFocus.requestFocus();
          },
          body: DecoratedBox(
            decoration: BoxDecoration(
              gradient: LinearGradient(
                begin: Alignment.topLeft,
                end: Alignment.bottomRight,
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
                          center: const Alignment(0.75, -0.75),
                          radius: 1.15,
                          colors: <Color>[
                            palette.accent.withValues(alpha: 0.13),
                            palette.stage.withValues(alpha: 0.0),
                          ],
                        ),
                      ),
                    ),
                  ),
                ),
                SafeArea(
                  child: wide
                      ? Row(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: <Widget>[
                            SizedBox(
                              width: 280,
                              child: sidebar(footer: actions),
                            ),
                            Expanded(child: content()),
                          ],
                        )
                      : Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            Align(
                              alignment: Alignment.centerLeft,
                              child: IconButton(
                                focusNode: _navigationFocus,
                                tooltip: '打开启动器导航',
                                icon: const Icon(Icons.menu),
                                onPressed: () =>
                                    _scaffold.currentState?.openDrawer(),
                              ),
                            ),
                            Expanded(child: content(topActions: actions)),
                          ],
                        ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}

class _PclSidebar extends StatelessWidget {
  const _PclSidebar({
    required this.palette,
    required this.colors,
    required this.text,
    required this.page,
    required this.starting,
    required this.statusColor,
    required this.hostTitle,
    required this.hostSubtitle,
    required this.modBadge,
    required this.onSelectPage,
    this.actions,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final _PclPage page;
  final bool starting;
  final Color statusColor;
  final String hostTitle;
  final String hostSubtitle;
  final String modBadge;
  final ValueChanged<_PclPage> onSelectPage;
  final Widget? actions;

  @override
  Widget build(BuildContext context) {
    return Container(
      decoration: BoxDecoration(
        color: palette.raised,
        border: Border(right: BorderSide(color: palette.line)),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(
              Space.s4,
              Space.s5,
              Space.s4,
              Space.s3,
            ),
            child: Column(
              children: <Widget>[
                _AppIconBadge(palette: palette, colors: colors, size: 64),
                const SizedBox(height: Space.s3),
                Text('Live2D-Ai', style: text.titleLarge),
                const SizedBox(height: Space.s1),
                Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: Space.s2,
                    vertical: Space.s1,
                  ),
                  decoration: BoxDecoration(
                    color: statusColor.withValues(alpha: 0.14),
                    borderRadius: BorderRadius.circular(
                      colors.radius(AppRadius.pill),
                    ),
                    border: Border.all(
                      color: statusColor.withValues(alpha: 0.4),
                    ),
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
                      Flexible(
                        child: Text(
                          hostTitle,
                          style: text.labelSmall,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                    ],
                  ),
                ),
                const SizedBox(height: Space.s1),
                Text(
                  hostSubtitle,
                  style: text.labelSmall
                      ?.copyWith(color: colors.contentMuted)
                      .merge(kAppCodeFont),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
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
          const Divider(height: 1),
          Expanded(
            child: ListView(
              padding: const EdgeInsets.symmetric(
                horizontal: Space.s3,
                vertical: Space.s3,
              ),
              children: <Widget>[
                _SidebarNavItem(
                  palette: palette,
                  colors: colors,
                  text: text,
                  icon: Icons.rocket_launch_outlined,
                  label: '启动台',
                  selected: page == _PclPage.launch,
                  onTap: () => onSelectPage(_PclPage.launch),
                ),
                const SizedBox(height: Space.s1),
                _SidebarNavItem(
                  palette: palette,
                  colors: colors,
                  text: text,
                  icon: Icons.extension_outlined,
                  label: 'Mod 管理',
                  badge: modBadge,
                  selected: page == _PclPage.mods,
                  onTap: () => onSelectPage(_PclPage.mods),
                ),
                const SizedBox(height: Space.s1),
                _SidebarNavItem(
                  palette: palette,
                  colors: colors,
                  text: text,
                  icon: Icons.download_for_offline_outlined,
                  label: '扩展安装',
                  selected: page == _PclPage.install,
                  onTap: () => onSelectPage(_PclPage.install),
                ),
                const SizedBox(height: Space.s1),
                _SidebarNavItem(
                  palette: palette,
                  colors: colors,
                  text: text,
                  icon: Icons.info_outline,
                  label: '运行与日志',
                  selected: page == _PclPage.info,
                  onTap: () => onSelectPage(_PclPage.info),
                ),
              ],
            ),
          ),
          if (actions != null) ...[const Divider(height: 1), actions!],
        ],
      ),
    );
  }
}

class _LaunchModeSelector extends StatelessWidget {
  const _LaunchModeSelector({
    required this.palette,
    required this.colors,
    required this.text,
    required this.mode,
    required this.onChanged,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final LauncherLaunchMode mode;
  final ValueChanged<LauncherLaunchMode> onChanged;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.all(Space.s1),
      decoration: BoxDecoration(
        color: palette.surface,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.md)),
        border: Border.all(color: palette.line),
      ),
      child: Row(
        children: <Widget>[
          Expanded(
            child: _ModeChip(
              palette: palette,
              colors: colors,
              text: text,
              label: '主窗口',
              selected: mode == LauncherLaunchMode.mainWindow,
              onTap: () => onChanged(LauncherLaunchMode.mainWindow),
            ),
          ),
          const SizedBox(width: Space.s1),
          Expanded(
            child: _ModeChip(
              palette: palette,
              colors: colors,
              text: text,
              label: '纯桌宠',
              selected: mode == LauncherLaunchMode.deskPetOnly,
              onTap: () => onChanged(LauncherLaunchMode.deskPetOnly),
            ),
          ),
        ],
      ),
    );
  }
}

class _ModeChip extends StatelessWidget {
  const _ModeChip({
    required this.palette,
    required this.colors,
    required this.text,
    required this.label,
    required this.selected,
    required this.onTap,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final String label;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final BorderRadius radius = BorderRadius.circular(
      colors.radius(AppRadius.sm),
    );
    return Material(
      color: selected ? palette.accent : Colors.transparent,
      borderRadius: radius,
      child: InkWell(
        borderRadius: radius,
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: Space.s2),
          child: Center(
            child: Text(
              label,
              style: text.labelMedium?.copyWith(
                color: selected ? palette.onAccent : colors.contentMuted,
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _SidebarNavItem extends StatelessWidget {
  const _SidebarNavItem({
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
      colors.radius(AppRadius.md),
    );
    return Material(
      color: selected ? palette.surfaceAlt : Colors.transparent,
      borderRadius: radius,
      child: InkWell(
        borderRadius: radius,
        onTap: onTap,
        child: Container(
          padding: const EdgeInsets.symmetric(
            horizontal: Space.s3,
            vertical: Space.s3,
          ),
          decoration: BoxDecoration(
            borderRadius: radius,
            border: Border.all(
              color: selected
                  ? palette.accent.withValues(alpha: 0.45)
                  : Colors.transparent,
            ),
          ),
          child: Row(
            children: <Widget>[
              Icon(
                icon,
                size: 18,
                color: selected ? palette.accent : colors.contentMuted,
              ),
              const SizedBox(width: Space.s3),
              Expanded(
                child: Text(
                  label,
                  style: text.labelLarge?.copyWith(
                    color: selected ? palette.ink : colors.contentMuted,
                  ),
                ),
              ),
              if (badge != null)
                Text(
                  badge!,
                  style: text.labelSmall
                      ?.copyWith(color: colors.contentMuted)
                      .merge(kAppCodeFont),
                ),
            ],
          ),
        ),
      ),
    );
  }
}

class _PclContentStage extends StatelessWidget {
  const _PclContentStage({
    required this.palette,
    required this.colors,
    required this.text,
    required this.page,
    required this.ready,
    required this.starting,
    required this.retryingPet,
    required this.launchMode,
    required this.hasModel,
    required this.modelLabel,
    required this.packages,
    required this.runtime,
    required this.readyCount,
    required this.enabledCount,
    required this.pet,
    required this.petReady,
    required this.stageModelForPet,
    required this.error,
    required this.modError,
    required this.petError,
    required this.logError,
    required this.bundledDirs,
    required this.selectedDir,
    required this.workshopNotice,
    required this.workshopError,
    required this.workshopBusy,
    required this.snapshot,
    required this.hostStatus,
    required this.manifestLabel,
    required this.onOpenModsPage,
    required this.onSelectModel,
    required this.onTogglePackage,
    required this.onUninstallPackage,
    required this.onRetryPet,
    required this.onUseStageModelForPet,
    required this.onDismissPetError,
    required this.onSelectBundled,
    required this.onPickDir,
    required this.onInstallSelected,
    required this.onInstallAll,
    required this.onRefreshWorkshop,
    this.topActions,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final _PclPage page;
  final bool ready;
  final bool starting;
  final bool retryingPet;
  final LauncherLaunchMode launchMode;
  final bool hasModel;
  final String modelLabel;
  final List<InstalledFunctionPackage> packages;
  final Map<String, ({bool ready, String? issue})> runtime;
  final int readyCount;
  final int enabledCount;
  final InstalledFunctionPackage? pet;
  final bool petReady;
  final String? stageModelForPet;
  final String? error;
  final String? modError;
  final String? petError;
  final String? logError;
  final List<String> bundledDirs;
  final String? selectedDir;
  final String? workshopNotice;
  final String? workshopError;
  final bool workshopBusy;
  final LauncherSnapshot snapshot;
  final Map<String, Object?> hostStatus;
  final String Function(String dir) manifestLabel;
  final VoidCallback onOpenModsPage;
  final VoidCallback onSelectModel;
  final void Function(InstalledFunctionPackage pkg, bool enabled)
  onTogglePackage;
  final void Function(InstalledFunctionPackage pkg) onUninstallPackage;
  final VoidCallback onRetryPet;
  final ValueChanged<String> onUseStageModelForPet;
  final VoidCallback onDismissPetError;
  final ValueChanged<String?> onSelectBundled;
  final VoidCallback onPickDir;
  final ValueChanged<bool> onInstallSelected;
  final VoidCallback onInstallAll;
  final VoidCallback onRefreshWorkshop;
  final Widget? topActions;

  @override
  Widget build(BuildContext context) {
    return ListView(
      padding: const EdgeInsets.all(Space.s5),
      children: <Widget>[
        if (error case final String msg?) ...<Widget>[
          _AlertBanner(
            palette: palette,
            colors: colors,
            text: text,
            message: msg,
            isError: true,
          ),
          const SizedBox(height: Space.s3),
        ],
        if (modError case final String msg?) ...<Widget>[
          _AlertBanner(
            palette: palette,
            colors: colors,
            text: text,
            message: msg,
            isError: true,
          ),
          const SizedBox(height: Space.s3),
        ],
        if (petError case final String msg?) ...<Widget>[
          _AlertBanner(
            palette: palette,
            colors: colors,
            text: text,
            message: msg,
            isError: true,
            onDismiss: onDismissPetError,
            dismissTooltip: '关闭桌宠错误提示',
          ),
          const SizedBox(height: Space.s3),
        ],
        if (logError case final String msg?) ...<Widget>[
          _AlertBanner(
            palette: palette,
            colors: colors,
            text: text,
            message: msg,
            isError: true,
          ),
          const SizedBox(height: Space.s3),
        ],
        if (page == _PclPage.launch) ...<Widget>[
          if (topActions != null) topActions!,
          if ((workshopError ?? workshopNotice) case final String message?) ...[
            _AlertBanner(
              palette: palette,
              colors: colors,
              text: text,
              message: message,
              isError: workshopError != null,
            ),
            const SizedBox(height: Space.s3),
          ],
          _ModeHintBanner(
            palette: palette,
            colors: colors,
            text: text,
            launchMode: launchMode,
            ready: ready,
          ),
          if (ready) ...<Widget>[
            const SizedBox(height: Space.s4),
            _StageModelCard(
              palette: palette,
              colors: colors,
              text: text,
              hasModel: hasModel,
              modelLabel: modelLabel,
              onSelectModel: onSelectModel,
            ),
          ],
          if (ready && pet != null) ...<Widget>[
            const SizedBox(height: Space.s3),
            Wrap(
              spacing: Space.s2,
              runSpacing: Space.s2,
              children: <Widget>[
                OutlinedButton(
                  onPressed: retryingPet ? null : onRetryPet,
                  child: Text(
                    petReady
                        ? '显示桌宠'
                        : !pet!.enabled
                        ? '打开桌宠'
                        : '重试桌宠',
                  ),
                ),
                if (stageModelForPet != null)
                  OutlinedButton(
                    onPressed: retryingPet
                        ? null
                        : () => onUseStageModelForPet(stageModelForPet!),
                    child: const Text('桌宠使用舞台模型'),
                  ),
              ],
            ),
          ],
          if (ready || packages.isNotEmpty) ...<Widget>[
            const SizedBox(height: Space.s4),
            _PackagesCard(
              palette: palette,
              colors: colors,
              text: text,
              ready: ready,
              packages: packages,
              runtime: runtime,
              readyCount: readyCount,
              enabledCount: enabledCount,
              busy: workshopBusy,
              onToggle: onTogglePackage,
              onOpenModsPage: onOpenModsPage,
            ),
          ],
        ] else if (page == _PclPage.mods) ...<Widget>[
          _ModsManagePage(
            palette: palette,
            colors: colors,
            text: text,
            ready: ready,
            packages: packages,
            runtime: runtime,
            readyCount: readyCount,
            enabledCount: enabledCount,
            busy: workshopBusy,
            notice: workshopNotice,
            error: workshopError,
            onToggle: onTogglePackage,
            onUninstall: onUninstallPackage,
            onRefresh: onRefreshWorkshop,
          ),
        ] else if (page == _PclPage.install) ...<Widget>[
          _InstallModsPage(
            palette: palette,
            colors: colors,
            text: text,
            ready: ready,
            bundledDirs: bundledDirs,
            selectedDir: selectedDir,
            busy: workshopBusy,
            notice: workshopNotice,
            error: workshopError,
            manifestLabel: manifestLabel,
            onSelectBundled: onSelectBundled,
            onPickDir: onPickDir,
            onInstallSelected: onInstallSelected,
            onInstallAll: onInstallAll,
          ),
        ] else ...<Widget>[
          _RuntimeInfoPage(
            palette: palette,
            colors: colors,
            text: text,
            snapshot: snapshot,
            hostStatus: hostStatus,
          ),
        ],
      ],
    );
  }
}

class _ModeHintBanner extends StatelessWidget {
  const _ModeHintBanner({
    required this.palette,
    required this.colors,
    required this.text,
    required this.launchMode,
    required this.ready,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final LauncherLaunchMode launchMode;
  final bool ready;

  @override
  Widget build(BuildContext context) {
    final bool isPet = launchMode == LauncherLaunchMode.deskPetOnly;
    return Container(
      padding: const EdgeInsets.all(Space.s4),
      decoration: BoxDecoration(
        color: palette.raised,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
        border: Border.all(color: palette.line),
        boxShadow: appRaisedShadow(palette),
      ),
      child: Row(
        children: <Widget>[
          Container(
            width: 44,
            height: 44,
            decoration: BoxDecoration(
              color: palette.accent.withValues(alpha: 0.14),
              borderRadius: BorderRadius.circular(colors.radius(AppRadius.md)),
              border: Border.all(color: palette.accent.withValues(alpha: 0.35)),
            ),
            child: Icon(
              isPet ? Icons.pets_outlined : Icons.desktop_windows_outlined,
              color: palette.accent,
            ),
          ),
          const SizedBox(width: Space.s4),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text(
                  isPet ? '纯桌宠模式 · 单形象低占用' : '主窗口模式 · 单形象低占用',
                  style: text.titleMedium,
                ),
                const SizedBox(height: Space.s1),
                Text(
                  isPet
                      ? '只启动透明桌面桌宠，不打开重复的主舞台窗口，避免双模型占用两份显存。'
                      : '只渲染主对话窗口内的舞台模型，启动时自动关闭桌宠，避免桌面与窗口同时出现两个形象。',
                  style: text.bodySmall?.copyWith(color: colors.contentMuted),
                ),
              ],
            ),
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
        border: Border.all(color: palette.accent.withValues(alpha: 0.38)),
      ),
      clipBehavior: Clip.antiAlias,
      child: Image.asset(
        'assets/icons/app_icon.png',
        width: size,
        height: size,
        fit: BoxFit.cover,
        errorBuilder: (BuildContext _, Object _, StackTrace? _) =>
            Icon(Icons.auto_awesome, color: palette.accent, size: size * 0.48),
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
      padding: const EdgeInsets.symmetric(
        horizontal: Space.s4,
        vertical: Space.s3,
      ),
      decoration: BoxDecoration(
        color: palette.surface,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
        border: Border.all(color: palette.line),
      ),
      child: Row(
        children: <Widget>[
          Icon(
            Icons.face_retouching_natural,
            color: hasModel ? palette.accent : colors.contentMuted,
          ),
          const SizedBox(width: Space.s3),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text('舞台模型', style: text.titleSmall),
                Text(
                  modelLabel,
                  style: text.bodySmall?.copyWith(color: colors.contentMuted),
                ),
              ],
            ),
          ),
          TextButton(onPressed: onSelectModel, child: const Text('选择模型')),
        ],
      ),
    );
  }
}

class _PackagesCard extends StatelessWidget {
  const _PackagesCard({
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
    required this.onOpenModsPage,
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
  final VoidCallback onOpenModsPage;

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
                onPressed: onOpenModsPage,
                child: const Text('全部 Mod'),
              ),
            ],
          ),
          for (final InstalledFunctionPackage pkg in packages)
            _ModRowTile(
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
      ),
    );
  }
}

class _ModsManagePage extends StatelessWidget {
  const _ModsManagePage({
    required this.palette,
    required this.colors,
    required this.text,
    required this.ready,
    required this.packages,
    required this.runtime,
    required this.readyCount,
    required this.enabledCount,
    required this.busy,
    required this.notice,
    required this.error,
    required this.onToggle,
    required this.onUninstall,
    required this.onRefresh,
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
  final String? notice;
  final String? error;
  final void Function(InstalledFunctionPackage pkg, bool enabled) onToggle;
  final void Function(InstalledFunctionPackage pkg) onUninstall;
  final VoidCallback onRefresh;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.all(Space.s4),
      decoration: BoxDecoration(
        color: palette.raised,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
        border: Border.all(color: palette.line),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Row(
            children: <Widget>[
              Icon(Icons.extension_outlined, color: palette.accent),
              const SizedBox(width: Space.s2),
              Expanded(
                child: Text(
                  ready
                      ? '功能包 $readyCount / $enabledCount 已就绪'
                      : '已安装 Mod（已选 $enabledCount / ${packages.length}）',
                  style: text.titleMedium,
                ),
              ),
              if (ready)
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
          if (packages.isEmpty)
            Padding(
              padding: const EdgeInsets.only(top: Space.s3),
              child: Text(
                '尚未安装功能包，可切换到左侧「扩展安装」一键安装随附功能包。',
                style: text.bodySmall?.copyWith(color: colors.contentMuted),
              ),
            )
          else
            for (final InstalledFunctionPackage pkg in packages)
              _ModRowTile(
                palette: palette,
                colors: colors,
                text: text,
                hostReady: ready,
                package: pkg,
                status: runtime[pkg.id],
                busy: busy,
                onToggle: (bool enabled) => onToggle(pkg, enabled),
                onUninstall: pkg.canUninstall ? () => onUninstall(pkg) : null,
              ),
        ],
      ),
    );
  }
}

class _InstallModsPage extends StatelessWidget {
  const _InstallModsPage({
    required this.palette,
    required this.colors,
    required this.text,
    required this.ready,
    required this.bundledDirs,
    required this.selectedDir,
    required this.busy,
    required this.notice,
    required this.error,
    required this.manifestLabel,
    required this.onSelectBundled,
    required this.onPickDir,
    required this.onInstallSelected,
    required this.onInstallAll,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final bool ready;
  final List<String> bundledDirs;
  final String? selectedDir;
  final bool busy;
  final String? notice;
  final String? error;
  final String Function(String dir) manifestLabel;
  final ValueChanged<String?> onSelectBundled;
  final VoidCallback onPickDir;
  final ValueChanged<bool> onInstallSelected;
  final VoidCallback onInstallAll;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.all(Space.s4),
      decoration: BoxDecoration(
        color: palette.raised,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
        border: Border.all(color: palette.line),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Text('扩展安装与本地导入', style: text.titleMedium),
          const SizedBox(height: Space.s1),
          Text(
            ready
                ? '选择含 mod.toml 的已解压目录或随附功能包。安装并启用会运行其中的进程，请确认来源可信。'
                : '安装新功能包需要先在左侧点「仅启动宿主」拉起宿主服务。已有 Mod 可直接在「Mod 管理」离线勾选。',
            style: text.bodySmall?.copyWith(color: colors.contentMuted),
          ),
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
          if (ready) ...<Widget>[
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
        ],
      ),
    );
  }
}

class _RuntimeInfoPage extends StatelessWidget {
  const _RuntimeInfoPage({
    required this.palette,
    required this.colors,
    required this.text,
    required this.snapshot,
    required this.hostStatus,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final LauncherSnapshot snapshot;
  final Map<String, Object?> hostStatus;

  @override
  Widget build(BuildContext context) {
    final List<(String, String)> rows = <(String, String)>[
      ('软件版本', 'Live2D-Ai 0.8.0-rc.8'),
      ('宿主状态', snapshot.phaseLabel),
      ('监听端口', snapshot.port == null ? '未启动' : '127.0.0.1:${snapshot.port}'),
      ('宿主 PID', snapshot.pid == null ? '—' : '${snapshot.pid}'),
      ('配置路径', '${hostStatus['config_path'] ?? '启动后读取'}'),
      ('日志目录', '${hostStatus['log_dir'] ?? '可点击左侧「打开日志目录」查看'}'),
    ];
    return Container(
      padding: const EdgeInsets.all(Space.s4),
      decoration: BoxDecoration(
        color: palette.raised,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.lg)),
        border: Border.all(color: palette.line),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Text('运行状态与环境信息', style: text.titleMedium),
          const SizedBox(height: Space.s3),
          for (final (String k, String v) in rows)
            Padding(
              padding: const EdgeInsets.only(bottom: Space.s2),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  SizedBox(
                    width: 88,
                    child: Text(
                      k,
                      style: text.labelMedium?.copyWith(
                        color: colors.contentMuted,
                      ),
                    ),
                  ),
                  Expanded(child: SelectableText(v, style: kAppCodeFont)),
                ],
              ),
            ),
        ],
      ),
    );
  }
}

class _ModRowTile extends StatelessWidget {
  const _ModRowTile({
    required this.palette,
    required this.colors,
    required this.text,
    required this.hostReady,
    required this.package,
    required this.status,
    required this.busy,
    required this.onToggle,
    this.onUninstall,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final bool hostReady;
  final InstalledFunctionPackage package;
  final ({bool ready, String? issue})? status;
  final bool busy;
  final ValueChanged<bool> onToggle;
  final VoidCallback? onUninstall;

  @override
  Widget build(BuildContext context) {
    final String? issue = status?.issue ?? package.reason;
    final bool isReady = package.enabled && status?.ready == true;
    final String subtitle =
        issue ??
        (!package.enabled
            ? '已停用'
            : !hostReady
            ? '启动时将加载'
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

    final actions = Wrap(
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        if (onUninstall != null)
          TextButton(
            onPressed: busy ? null : onUninstall,
            child: const Text('卸载'),
          ),
        Switch(
          value: package.enabled,
          onChanged:
              !busy && (package.selectable || (hostReady && package.enabled))
              ? onToggle
              : null,
        ),
      ],
    );
    final info = Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Icon(_iconForMod(package.id), color: statusColor, size: 18),
        const SizedBox(width: Space.s3),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                package.name.isEmpty ? package.id : package.name,
                style: text.labelLarge,
              ),
              Text(
                subtitle,
                style: text.bodySmall?.copyWith(
                  color: issue != null ? palette.danger : colors.contentMuted,
                ),
              ),
            ],
          ),
        ),
      ],
    );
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
        child: LayoutBuilder(
          builder: (context, constraints) =>
              Breakpoints.sizeClassOf(constraints.maxWidth) == SizeClass.compact
              ? Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    info,
                    Align(alignment: Alignment.centerRight, child: actions),
                  ],
                )
              : Row(
                  children: [
                    Expanded(child: info),
                    actions,
                  ],
                ),
        ),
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
