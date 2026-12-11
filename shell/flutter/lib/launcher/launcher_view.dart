/// Windows 原生启动器主界面（使用设计令牌，零裸色/零裸圆角）。
library;

import 'package:flutter/material.dart';

import '../design/tokens.dart';
import '../ui/theme.dart';
import 'function_packages.dart';
import 'phase.dart';

class LauncherHomeView extends StatelessWidget {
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
    required this.onOpenSession,
    required this.onSelectModel,
    required this.onManagePackages,
    required this.onRetryPet,
    required this.onUseStageModelForPet,
    required this.onStopHost,
    required this.onShowLogs,
    required this.onDismissPetError,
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
  final VoidCallback onOpenSession;
  final VoidCallback onSelectModel;
  final VoidCallback onManagePackages;
  final VoidCallback onRetryPet;
  final ValueChanged<String> onUseStageModelForPet;
  final VoidCallback onStopHost;
  final VoidCallback onShowLogs;
  final VoidCallback onDismissPetError;

  @override
  Widget build(BuildContext context) {
    final AppPalette palette = appPaletteOf(context);
    final AppColors colors = appColorsOf(context);
    final TextTheme text = Theme.of(context).textTheme;

    final bool ready = snapshot.phase == LauncherPhase.ready;
    final Iterable<InstalledFunctionPackage> enabled = packages.where(
      (InstalledFunctionPackage p) => p.enabled,
    );
    final int readyCount = enabled
        .where((InstalledFunctionPackage p) => runtime[p.id]?.ready == true)
        .length;
    final InstalledFunctionPackage? pet = packages
        .where((InstalledFunctionPackage p) => p.id == 'desk-pet')
        .firstOrNull;
    final String modelUrl = hostStatus['active_model_url'] as String? ?? '';
    final String modelLabel = modelUrl.isEmpty
        ? '尚未加载模型'
        : '${hostStatus['active_model_id']}';
    final List<String>? modelSegments = Uri.tryParse(modelUrl)?.pathSegments;
    final String? stageModelForPet =
        pet != null &&
            runtime['desk-pet']?.issue != null &&
            modelSegments != null &&
            modelSegments.length > 1 &&
            modelSegments.first == 'models'
        ? modelSegments.skip(1).join('/')
        : null;

    final Color statusColor = starting
        ? palette.warning
        : ready
        ? palette.success
        : snapshot.phase == LauncherPhase.failed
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
                      center: const Alignment(-0.75, -0.85),
                      radius: 1.15,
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
                  constraints: const BoxConstraints(maxWidth: 740),
                  child: ListView(
                    shrinkWrap: true,
                    padding: const EdgeInsets.symmetric(
                      horizontal: Space.s6,
                      vertical: Space.s6,
                    ),
                    children: <Widget>[
                      _HeroCard(
                        palette: palette,
                        colors: colors,
                        text: text,
                        ready: ready,
                        starting: starting,
                        statusColor: statusColor,
                        hostTitle: starting
                            ? '正在连接本地宿主…'
                            : '宿主${snapshot.phaseLabel}',
                        hostSubtitle: snapshot.port == null
                            ? snapshot.message
                            : '127.0.0.1:${snapshot.port}',
                        onOpenSession: onOpenSession,
                        onRetry: onStart,
                      ),
                      if (error case final String msg?) ...<Widget>[
                        const SizedBox(height: Space.s4),
                        _ErrorBanner(
                          palette: palette,
                          text: text,
                          message: msg,
                        ),
                      ],
                      if (ready) ...<Widget>[
                        const SizedBox(height: Space.s4),
                        _StageModelCard(
                          palette: palette,
                          colors: colors,
                          text: text,
                          hasModel: modelUrl.isNotEmpty,
                          modelLabel: modelLabel,
                          onSelectModel: onSelectModel,
                        ),
                        const SizedBox(height: Space.s4),
                        _PackagesCard(
                          palette: palette,
                          colors: colors,
                          text: text,
                          packages: packages,
                          runtime: runtime,
                          readyCount: readyCount,
                          enabledCount: enabled.length,
                          onManagePackages: onManagePackages,
                        ),
                      ],
                      if (modError case final String msg?) ...<Widget>[
                        const SizedBox(height: Space.s3),
                        _ErrorBanner(
                          palette: palette,
                          text: text,
                          message: msg,
                        ),
                      ],
                      if (petError case final String msg?) ...<Widget>[
                        const SizedBox(height: Space.s3),
                        _ErrorBanner(
                          palette: palette,
                          text: text,
                          message: msg,
                          onDismiss: onDismissPetError,
                          dismissTooltip: '关闭桌宠错误提示',
                        ),
                      ],
                      if (logError case final String msg?) ...<Widget>[
                        const SizedBox(height: Space.s3),
                        _ErrorBanner(
                          palette: palette,
                          text: text,
                          message: msg,
                        ),
                      ],
                      const SizedBox(height: Space.s4),
                      _FooterActionsBar(
                        palette: palette,
                        colors: colors,
                        ready: ready,
                        recovering: recovering,
                        retryingPet: retryingPet,
                        pet: pet,
                        petReady: runtime['desk-pet']?.ready == true,
                        stageModelForPet: stageModelForPet,
                        onRetryPet: onRetryPet,
                        onUseStageModelForPet: onUseStageModelForPet,
                        onStopHost: onStopHost,
                        onShowLogs: onShowLogs,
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

class _HeroCard extends StatelessWidget {
  const _HeroCard({
    required this.palette,
    required this.colors,
    required this.text,
    required this.ready,
    required this.starting,
    required this.statusColor,
    required this.hostTitle,
    required this.hostSubtitle,
    required this.onOpenSession,
    required this.onRetry,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final bool ready;
  final bool starting;
  final Color statusColor;
  final String hostTitle;
  final String hostSubtitle;
  final VoidCallback onOpenSession;
  final VoidCallback onRetry;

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
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.center,
              children: <Widget>[
                Container(
                  width: 64,
                  height: 64,
                  decoration: BoxDecoration(
                    color: palette.surfaceAlt,
                    borderRadius: BorderRadius.circular(
                      colors.radius(AppRadius.lg),
                    ),
                    border: Border.all(
                      color: palette.accent.withValues(alpha: 0.35),
                    ),
                  ),
                  clipBehavior: Clip.antiAlias,
                  child: Image.asset(
                    'assets/icons/app_icon.png',
                    width: 64,
                    height: 64,
                    fit: BoxFit.cover,
                    errorBuilder:
                        (BuildContext _, Object _, StackTrace? _) => Icon(
                          Icons.auto_awesome,
                          color: palette.accent,
                          size: 30,
                        ),
                  ),
                ),
                const SizedBox(width: Space.s4),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          Text('Live2D-Ai', style: text.titleLarge),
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
                      const SizedBox(height: Space.s2),
                      Wrap(
                        spacing: Space.s2,
                        runSpacing: Space.s1,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: <Widget>[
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
                                color: statusColor.withValues(alpha: 0.42),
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
                                Text(hostTitle, style: text.labelMedium),
                              ],
                            ),
                          ),
                          Text(
                            hostSubtitle,
                            style: text.bodySmall
                                ?.copyWith(color: colors.contentMuted)
                                .merge(kAppCodeFont),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: Space.s3),
                if (ready)
                  FilledButton(
                    onPressed: onOpenSession,
                    child: const Text('开始对话'),
                  )
                else if (!starting)
                  FilledButton(onPressed: onRetry, child: const Text('重试')),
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
          Container(
            width: 40,
            height: 40,
            decoration: BoxDecoration(
              color: palette.surfaceAlt,
              borderRadius: BorderRadius.circular(colors.radius(AppRadius.md)),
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
    required this.packages,
    required this.runtime,
    required this.readyCount,
    required this.enabledCount,
    required this.onManagePackages,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final List<InstalledFunctionPackage> packages;
  final Map<String, ({bool ready, String? issue})> runtime;
  final int readyCount;
  final int enabledCount;
  final VoidCallback onManagePackages;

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
                  '功能包 $readyCount / $enabledCount 已就绪',
                  style: text.titleSmall,
                ),
              ),
              OutlinedButton(
                onPressed: onManagePackages,
                child: const Text('管理功能包'),
              ),
            ],
          ),
          if (packages.isNotEmpty) ...<Widget>[
            const SizedBox(height: Space.s3),
            Wrap(
              spacing: Space.s2,
              runSpacing: Space.s2,
              children: <Widget>[
                for (final InstalledFunctionPackage pkg in packages)
                  _PackageChip(
                    palette: palette,
                    colors: colors,
                    text: text,
                    package: pkg,
                    status: runtime[pkg.id],
                  ),
              ],
            ),
          ],
        ],
      ),
    );
  }
}

class _PackageChip extends StatelessWidget {
  const _PackageChip({
    required this.palette,
    required this.colors,
    required this.text,
    required this.package,
    required this.status,
  });

  final AppPalette palette;
  final AppColors colors;
  final TextTheme text;
  final InstalledFunctionPackage package;
  final ({bool ready, String? issue})? status;

  @override
  Widget build(BuildContext context) {
    final String? issue = status?.issue ?? package.reason;
    final bool isReady = package.enabled && status?.ready == true;
    final String subtitle =
        issue ??
        (!package.enabled
            ? '已停用'
            : isReady
            ? '已就绪'
            : '正在等待功能就绪');
    final Color dotColor = issue != null
        ? palette.danger
        : !package.enabled
        ? colors.contentMuted
        : isReady
        ? palette.success
        : palette.warning;

    return Container(
      constraints: const BoxConstraints(minWidth: 196, maxWidth: 316),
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
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Container(
            width: Space.s2,
            height: Space.s2,
            decoration: BoxDecoration(color: dotColor, shape: BoxShape.circle),
          ),
          const SizedBox(width: Space.s2),
          Flexible(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Text(package.name, style: text.labelLarge),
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
      ),
    );
  }
}

class _ErrorBanner extends StatelessWidget {
  const _ErrorBanner({
    required this.palette,
    required this.text,
    required this.message,
    this.onDismiss,
    this.dismissTooltip,
  });

  final AppPalette palette;
  final TextTheme text;
  final String message;
  final VoidCallback? onDismiss;
  final String? dismissTooltip;

  @override
  Widget build(BuildContext context) {
    final AppColors colors = appColorsOf(context);
    return Container(
      padding: const EdgeInsets.symmetric(
        horizontal: Space.s4,
        vertical: Space.s3,
      ),
      decoration: BoxDecoration(
        color: palette.dangerSurface,
        borderRadius: BorderRadius.circular(colors.radius(AppRadius.md)),
        border: Border.all(color: palette.dangerBorder),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Icon(Icons.error_outline, color: palette.danger, size: 18),
          const SizedBox(width: Space.s3),
          Expanded(
            child: SelectableText(
              message,
              style: text.bodySmall?.copyWith(color: palette.danger),
            ),
          ),
          if (onDismiss != null)
            IconButton(
              tooltip: dismissTooltip,
              icon: Icon(Icons.close, color: palette.danger, size: 18),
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
