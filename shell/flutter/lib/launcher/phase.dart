/// 启动器上用户能看见的五种状态。
///
/// 文案在这里，界面只拿 [phaseLabel]，避免两处各写一遍。
library;

/// 未运行 / 启动中 / 就绪 / 端口占用 / 启动失败。
enum LauncherPhase {
  /// 没有可接回的宿主。
  idle,

  /// 正在拉起，或正在等已有进程的就绪接口。
  starting,

  /// `GET /api/v1/app/status` 已成功。
  ready,

  /// 端口上已有别的监听，或宿主因绑定失败退出。
  portBusy,

  /// 其它启动失败。窗口还在，可以重试。
  failed,
}

/// 启动器当前一帧。纯数据，测试直接比字段。
class LauncherSnapshot {
  const LauncherSnapshot({
    required this.phase,
    this.pid,
    this.port,
    this.exePath,
    this.message = '',
  });

  const LauncherSnapshot.notRunning()
    : this(phase: LauncherPhase.idle, message: '没有宿主在运行');

  final LauncherPhase phase;
  final int? pid;
  final int? port;
  final String? exePath;
  final String message;

  /// 空闲、占用、失败都可以再试。启动中和就绪不行。
  bool get canStart =>
      phase == LauncherPhase.idle ||
      phase == LauncherPhase.portBusy ||
      phase == LauncherPhase.failed;

  /// 只停记录里的这一份。没有 pid 就不显示停止。
  bool get canStop => pid != null;

  String get phaseLabel => switch (phase) {
    LauncherPhase.idle => '未运行',
    LauncherPhase.starting => '启动中',
    LauncherPhase.ready => '就绪',
    LauncherPhase.portBusy => '端口占用',
    LauncherPhase.failed => '启动失败',
  };
}
