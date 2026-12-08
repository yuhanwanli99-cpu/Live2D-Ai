/// 启动、接回、停止。状态机不碰真进程，依赖 [HostProcessPort] 等窄接口。
library;

import 'config_dir.dart';
import 'function_packages.dart';
import 'host_port.dart';
import 'instance_record.dart';
import 'phase.dart';
import 'port_listen.dart';

/// 轮询间隔。用 microseconds 是为了避开界面动效时长那条扫描（那条只认
/// `Duration(milliseconds:)`），这里是等宿主就绪，不是过渡动画。
const Duration hostPollGap = Duration(microseconds: 200000);

const Duration hostReadyTimeout = Duration(seconds: 20);

class LauncherController {
  LauncherController({
    required this.processes,
    required this.ready,
    required this.occupants,
    required this.store,
    required this.locator,
    this.port = defaultHostPort,
    this.readyTimeout = hostReadyTimeout,
    this.pause = _defaultPause,
    this.openSession,
    this.installPackages,
    this.functionPackageInstaller,
    DateTime Function()? now,
  }) : now = now ?? DateTime.now;

  final HostProcessPort processes;
  final ReadyProbe ready;
  final OccupantLookup occupants;
  final InstanceStore store;
  final HostLocator locator;
  final int port;
  final Duration readyTimeout;
  final Future<void> Function() pause;
  final Future<void> Function()? openSession;

  /// M5：安装发布包自带的功能包（启动器「安装功能包」按钮）。
  final Future<String> Function()? installPackages;
  final FunctionPackageInstaller? Function(int port)? functionPackageInstaller;

  bool get canManageFunctionPackages =>
      !_op &&
      snapshot.phase == LauncherPhase.ready &&
      functionPackageInstaller != null;

  FunctionPackageInstaller? createFunctionPackageInstaller() {
    if (!canManageFunctionPackages) return null;
    return functionPackageInstaller?.call(snapshot.port ?? port);
  }

  /// 安装结果/进度提示（不写进宿主状态机）。
  String? installNotice;

  final DateTime Function() now;

  LauncherSnapshot snapshot = const LauncherSnapshot.notRunning();

  final List<void Function()> _listeners = <void Function()>[];
  bool _op = false;

  /// 停止时加一。进行中的启动看到代数变了就不再覆盖停止结果。
  int _generation = 0;

  void addListener(void Function() listener) {
    _listeners.add(listener);
  }

  void removeListener(void Function() listener) {
    _listeners.remove(listener);
  }

  /// 打开窗口后调用。没有记录就停在未运行，不自己拉起宿主。
  /// M5（2026-11-28 验收修复）：启动器上的「安装功能包」入口。
  ///
  /// 只在本机宿主就绪后运行；结果写 installNotice，界面即时可见，
  /// 安装本身走宿主 POST /api/v1/mods/discovered（Origin 校验真实开启）。
  Future<void> installFunctionPackages() async {
    final Future<String> Function()? install = installPackages;
    if (install == null || _op || snapshot.phase != LauncherPhase.ready) {
      return;
    }
    _op = true;
    installNotice = '正在安装功能包…';
    _emit(snapshot);
    try {
      installNotice = await install();
    } catch (error) {
      installNotice = '安装失败：$error';
    }
    _op = false;
    _emit(snapshot);
  }

  bool get canStartConversation => !_op && openSession != null;

  Future<void> startConversation() async {
    final open = openSession;
    if (_op || open == null) return;
    _op = true;
    final int generation = _generation;
    _emit(snapshot);
    try {
      await _startBody(generation);
      if (_generation == generation && snapshot.phase == LauncherPhase.ready) {
        await open();
      }
    } catch (error) {
      if (_generation == generation) {
        _emit(
          LauncherSnapshot(
            phase: LauncherPhase.failed,
            pid: snapshot.pid,
            port: snapshot.port,
            exePath: snapshot.exePath,
            message: '无法打开对话：$error',
          ),
        );
      }
    } finally {
      _op = false;
      _emit(snapshot);
    }
  }

  Future<void> refresh() async {
    if (_op) return;
    _op = true;
    try {
      await _refreshBody();
    } finally {
      _op = false;
      _emit(snapshot);
    }
  }

  Future<void> start() async {
    if (_op || snapshot.phase == LauncherPhase.starting) return;
    if (snapshot.phase == LauncherPhase.ready) return;
    _op = true;
    final int generation = _generation;
    try {
      await _startBody(generation);
    } finally {
      _op = false;
    }
  }

  /// 只结束记录里的那一份，并且先核对 pid 现在还是不是同一个 exe。
  ///
  /// 过期记录里的 pid 可能已经被别的程序复用；这时清掉记录，不结束别人。
  Future<void> stop() async {
    _generation += 1;
    final int generation = _generation;
    final InstanceRecord? record = await store.read();
    final int? pid = snapshot.pid ?? record?.pid;
    if (pid == null) {
      await store.clear();
      _emit(const LauncherSnapshot.notRunning());
      return;
    }
    final String? exePath = snapshot.exePath ?? record?.exePath;
    if (exePath != null && !await processes.owns(pid, exePath)) {
      await store.clear();
      if (_generation != generation) return;
      _emit(
        const LauncherSnapshot(
          phase: LauncherPhase.idle,
          message: '记录的宿主已不在，未结束其他进程',
        ),
      );
      return;
    }
    try {
      await processes.stop(pid);
    } catch (error) {
      if (_generation != generation) return;
      _emit(
        LauncherSnapshot(
          phase: LauncherPhase.failed,
          pid: pid,
          port: snapshot.port ?? port,
          exePath: snapshot.exePath,
          message: '停止失败：$error',
        ),
      );
      return;
    }
    final DateTime deadline = now().add(const Duration(seconds: 5));
    while (await processes.isAlive(pid) && now().isBefore(deadline)) {
      await pause();
    }
    if (_generation != generation) return;
    if (await processes.isAlive(pid)) {
      _emit(
        LauncherSnapshot(
          phase: LauncherPhase.failed,
          pid: pid,
          port: snapshot.port ?? port,
          exePath: snapshot.exePath,
          message: '停止失败，进程仍在',
        ),
      );
      return;
    }
    await store.clear();
    final int watched = snapshot.port ?? port;
    final String? occupant = await occupants.describe(watched);
    if (_generation != generation) return;
    if (occupant != null) {
      _emit(
        LauncherSnapshot(
          phase: LauncherPhase.portBusy,
          port: watched,
          message: '进程已退出，但端口仍被占用。$occupant',
        ),
      );
    } else {
      _emit(const LauncherSnapshot.notRunning());
    }
  }

  Future<void> _refreshBody() async {
    final int generation = _generation;
    final InstanceRecord? record = await _liveRecord();
    if (_generation != generation) return;
    if (record == null) {
      _emit(const LauncherSnapshot.notRunning());
      return;
    }
    if (await ready.isReady(record.port)) {
      if (_generation != generation) return;
      _emit(_readyFrom(record, '已接回正在运行的宿主'));
      return;
    }
    _emit(_startingFrom(record, '正在接回已有宿主'));
    final LauncherSnapshot next = await _waitReady(
      StartedHost.fromRecord(record),
      record.port,
      generation: generation,
      stopOnTimeout: false,
    );
    if (_generation == generation) _emit(next);
  }

  Future<void> _startBody(int generation) async {
    final InstanceRecord? record = await _liveRecord();
    if (record != null) {
      if (await ready.isReady(record.port)) {
        if (_generation != generation) return;
        _emit(_readyFrom(record, '已接回正在运行的宿主'));
        return;
      }
      _emit(_startingFrom(record, '正在接回已有宿主'));
      final LauncherSnapshot next = await _waitReady(
        StartedHost.fromRecord(record),
        record.port,
        generation: generation,
        stopOnTimeout: false,
      );
      if (_generation == generation) _emit(next);
      return;
    }

    final String? exe = await locator.findExe();
    if (_generation != generation) return;
    if (exe == null) {
      _emit(
        const LauncherSnapshot(
          phase: LauncherPhase.failed,
          message: '找不到宿主程序 live2d-ai-desktop.exe，应与启动器放在同一目录',
        ),
      );
      return;
    }

    final String? occupant = await occupants.describe(port);
    if (_generation != generation) return;
    if (occupant != null) {
      _emit(
        LauncherSnapshot(
          phase: LauncherPhase.portBusy,
          port: port,
          message: occupant,
        ),
      );
      return;
    }

    _emit(
      LauncherSnapshot(
        phase: LauncherPhase.starting,
        port: port,
        exePath: exe,
        message: '正在启动宿主',
      ),
    );
    final StartedHost host;
    try {
      host = await processes.start(exePath: exe, port: port);
    } catch (error) {
      if (_generation != generation) return;
      _emit(
        LauncherSnapshot(
          phase: LauncherPhase.failed,
          port: port,
          exePath: exe,
          message: '启动宿主失败：$error',
        ),
      );
      return;
    }
    if (_generation != generation) {
      await _stopQuiet(host.pid);
      await store.clear();
      return;
    }
    final InstanceRecord started = InstanceRecord(
      pid: host.pid,
      port: port,
      exePath: exe,
    );
    try {
      await store.write(started);
    } catch (error) {
      await _stopQuiet(host.pid);
      if (_generation != generation) return;
      _emit(
        LauncherSnapshot(
          phase: LauncherPhase.failed,
          port: port,
          exePath: exe,
          message: '无法记下宿主进程：$error',
        ),
      );
      return;
    }
    _emit(_startingFrom(started, '正在启动宿主'));
    final LauncherSnapshot next = await _waitReady(
      host,
      port,
      generation: generation,
      stopOnTimeout: true,
    );
    if (_generation == generation) _emit(next);
  }

  Future<LauncherSnapshot> _waitReady(
    StartedHost host,
    int watchedPort, {
    required int generation,
    required bool stopOnTimeout,
  }) async {
    final DateTime deadline = now().add(readyTimeout);
    while (true) {
      if (_generation != generation) {
        return const LauncherSnapshot.notRunning();
      }
      if (await ready.isReady(watchedPort)) {
        if (_generation != generation) {
          return const LauncherSnapshot.notRunning();
        }
        return LauncherSnapshot(
          phase: LauncherPhase.ready,
          pid: host.pid,
          port: watchedPort,
          exePath: host.exePath,
          message: '宿主已就绪',
        );
      }
      if (!await processes.isAlive(host.pid)) {
        if (_generation != generation) {
          return const LauncherSnapshot.notRunning();
        }
        return _deadSnapshot(host, watchedPort);
      }
      if (!now().isBefore(deadline)) {
        if (stopOnTimeout) {
          await _stopQuiet(host.pid);
          await store.clear();
          return LauncherSnapshot(
            phase: LauncherPhase.failed,
            port: watchedPort,
            exePath: host.exePath,
            message: '服务未在时限内就绪，已结束这次尝试',
          );
        }
        return LauncherSnapshot(
          phase: LauncherPhase.failed,
          pid: host.pid,
          port: watchedPort,
          exePath: host.exePath,
          message: '宿主进程还在，但就绪接口没有成功',
        );
      }
      await pause();
    }
  }

  Future<LauncherSnapshot> _deadSnapshot(
    StartedHost host,
    int watchedPort,
  ) async {
    await store.clear();
    final String tail = outputTail(host.output());
    final String? occupant = await occupants.describe(watchedPort);
    if (looksLikeBindFailure(tail) || occupant != null) {
      final String message =
          occupant ??
          (tail.isEmpty ? '绑定 127.0.0.1:$watchedPort 失败' : '绑定失败：$tail');
      return LauncherSnapshot(
        phase: LauncherPhase.portBusy,
        port: watchedPort,
        message: message,
      );
    }
    return LauncherSnapshot(
      phase: LauncherPhase.failed,
      port: watchedPort,
      exePath: host.exePath,
      message: tail.isEmpty ? '宿主进程已退出' : '启动失败：$tail',
    );
  }

  /// 记录还在、进程还在、而且确实还是那个 exe 才返回。否则清记录。
  Future<InstanceRecord?> _liveRecord() async {
    final InstanceRecord? record = await store.read();
    if (record == null) return null;
    if (await processes.owns(record.pid, record.exePath)) return record;
    await store.clear();
    return null;
  }

  LauncherSnapshot _readyFrom(InstanceRecord record, String message) {
    return LauncherSnapshot(
      phase: LauncherPhase.ready,
      pid: record.pid,
      port: record.port,
      exePath: record.exePath,
      message: message,
    );
  }

  LauncherSnapshot _startingFrom(InstanceRecord record, String message) {
    return LauncherSnapshot(
      phase: LauncherPhase.starting,
      pid: record.pid,
      port: record.port,
      exePath: record.exePath,
      message: message,
    );
  }

  Future<void> _stopQuiet(int pid) async {
    try {
      await processes.stop(pid);
    } catch (_) {}
  }

  void _emit(LauncherSnapshot next) {
    snapshot = next;
    for (final void Function() listener in List<void Function()>.of(
      _listeners,
    )) {
      listener();
    }
  }
}

Future<void> _defaultPause() => Future<void>.delayed(hostPollGap);
