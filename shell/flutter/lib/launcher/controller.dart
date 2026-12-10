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

typedef StartupLock = Future<void> Function(
  Future<void> Function() action, {
  bool Function()? isCancelled,
});

class StartupLockTimeout implements Exception {
  const StartupLockTimeout();

  @override
  String toString() => '另一启动器正在操作同一安装的宿主，请稍后重试。';
}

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
    this.withStartupLock,
    this.findListeningHost,
    this.processBirth,
    this.readLaunchId,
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
  final StartupLock? withStartupLock;
  final Future<int?> Function(int port, String exe)? findListeningHost;
  final int? Function(int pid)? processBirth;
  final Future<String?> Function(int port, int pid)? readLaunchId;
  Future<void>? _startingTask;
  InstanceRecord? _created;
  InstanceRecord? _selected;

  int? get startedPid => _created?.pid;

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
      await _locked(() async {
        final exe = await locator.findExe();
        final record = exe == null ? null : await _currentRecord(exe);
        if (record != null && await _isReady(record)) {
          _emit(_readyFrom(record, '已接回正在运行的宿主'));
          return;
        }
        final occupant = await occupants.describe(port);
        _emit(
          occupant == null
              ? const LauncherSnapshot.notRunning()
              : record != null
              ? LauncherSnapshot(
                  phase: LauncherPhase.failed,
                  port: port,
                  exePath: exe,
                  message: '宿主未响应。请重试连接。',
                )
              : _busy(occupant),
        );
      });
    } on StartupLockTimeout catch (error) {
      _emit(
        LauncherSnapshot(
          phase: LauncherPhase.failed,
          port: port,
          message: error.toString(),
        ),
      );
    } finally {
      _op = false;
      _emit(snapshot);
    }
  }

  Future<void> start() async {
    if (_op || snapshot.phase == LauncherPhase.starting) return;
    _op = true;
    try {
      await _startBody(_generation);
    } finally {
      _op = false;
      _emit(snapshot);
    }
  }

  Future<void> close() => _stop(onlyCreated: true);

  Future<void> stop() => _stop(onlyCreated: false);

  Future<void> _stop({required bool onlyCreated}) async {
    ++_generation;
    final requested = _selected;
    try {
      await _startingTask;
    } catch (_) {
      // 启动错误已经由启动界面显示；退出仍需回收已经创建的进程。
    }
    if (onlyCreated && _created == null) return;
    await _locked(() async {
      final exe = await locator.findExe();
      final target = onlyCreated ? _created : requested;
      if (exe == null || (onlyCreated && target == null)) return;
      try {
        final current = await _currentRecord(exe);
        final record = target == null
            ? current
            : current != null && _sameLaunch(target, current)
            ? current
            : await _owns(target)
            ? target
            : await _successor(exe, target) ?? target;
        if (record == null ||
            !await _owns(record) ||
            (target == null && !await _listenerMatches(record))) {
          if (record != null && !await _owns(record)) {
            await store.clearIf(record);
          }
          if (onlyCreated) _created = null;
          _selected = null;
          _emit(
            const LauncherSnapshot(
              phase: LauncherPhase.idle,
              message: '记录的宿主已不在，未结束其他进程',
            ),
          );
          return;
        }
        final process = processes;
        final graceful =
            process is OwnedHostStop &&
            await _listenerMatches(record) &&
            await (process as OwnedHostStop).requestStop(
              port,
              record.pid,
              record.launchId,
            );
        if (graceful) {
          await _waitForExit(record);
        }
        await _terminate(record);
        await store.clearIf(record);
        if (!graceful) {
          final successor = await _successor(exe, record);
          if (successor != null) {
            await _terminate(successor);
            await store.clearIf(successor);
          }
        }
        if (_created != null && _sameLaunch(_created!, record)) _created = null;
        _selected = null;
        final occupant = await occupants.describe(port);
        _emit(
          occupant == null
              ? const LauncherSnapshot.notRunning()
              : _busy(occupant),
        );
      } catch (error) {
        _emit(
          LauncherSnapshot(
            phase: LauncherPhase.failed,
            pid: target?.pid,
            port: port,
            exePath: exe,
            message: '停止失败：$error',
          ),
        );
      }
    });
  }

  bool _sameLaunch(InstanceRecord first, InstanceRecord second) =>
      first.sameInstance(second) ||
      first.launchId != null && first.launchId == second.launchId;

  Future<InstanceRecord?> _successor(
    String exe,
    InstanceRecord previous,
  ) async {
    if (previous.launchId == null) return null;
    final deadline = now().add(const Duration(seconds: 4));
    do {
      final candidate = await _listeningRecord(exe);
      if (candidate != null && candidate.launchId != null) {
        return _sameLaunch(previous, candidate) ? candidate : null;
      }
      if (candidate == null && await occupants.describe(port) != null) {
        return null;
      }
      await pause();
    } while (now().isBefore(deadline));
    return null;
  }

  Future<void> _locked(
    Future<void> Function() action, {
    bool Function()? isCancelled,
  }) => withStartupLock?.call(action, isCancelled: isCancelled) ?? action();

  Future<void> _startBody(int generation) async {
    bool isCancelled() => _generation != generation;
    try {
      await _locked(() async {
        if (isCancelled()) return;
        // 关窗只等待已经拿到锁的启动流程，以便接住尚未返回的进程。
        final task = _startLocked(generation);
        _startingTask = task;
        try {
          await task;
        } finally {
          _startingTask = null;
        }
      }, isCancelled: isCancelled);
    } on StartupLockTimeout catch (error) {
      if (isCancelled()) return;
      _emit(
        LauncherSnapshot(
          phase: LauncherPhase.failed,
          port: port,
          message: error.toString(),
        ),
      );
    }
  }

  Future<void> _startLocked(int generation) async {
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
    final previous = await store.read();
    var record = await _currentRecord(exe);
    if (record == null &&
        previous != null &&
        previous.port == port &&
        sameProcessPath(previous.exePath, exe)) {
      record = await _successor(exe, previous);
      if (record != null && _generation == generation) {
        await store.write(record);
      }
    }
    if (_generation != generation) return;
    if (record != null) {
      _emit(_startingFrom(record, '正在接回已有宿主'));
      final next = await _waitReady(
        StartedHost.fromRecord(record),
        record,
        generation: generation,
        stopOnTimeout: false,
      );
      if (_generation == generation) {
        _emit(
          next.phase == LauncherPhase.ready
              ? _readyFrom(record, '已接回正在运行的宿主')
              : next,
        );
      }
      return;
    }
    final occupant = await occupants.describe(port);
    if (_generation != generation) return;
    if (occupant != null) {
      _emit(_busy(occupant));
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
    if (_generation != generation) return;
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
    final started = InstanceRecord(
      pid: host.pid,
      port: port,
      exePath: exe,
      birth: host.birth,
      launchId: host.launchId,
    );
    _created = started;
    try {
      if (_generation != generation) return;
      try {
        await store.write(started);
      } catch (error) {
        await _terminate(started);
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
      if (_generation != generation) return;
      _emit(_startingFrom(started, '正在启动宿主'));
      final next = await _waitReady(
        host,
        started,
        generation: generation,
        stopOnTimeout: true,
      );
      if (_generation == generation) {
        if (next.phase == LauncherPhase.ready) {
          _selected = started;
        } else {
          _created = null;
        }
        _emit(next);
      }
    } finally {
      try {
        if (_generation != generation) {
          await _terminate(started);
          await store.clearIf(started);
          _created = null;
        }
      } finally {
        host.release?.call();
      }
    }
  }

  Future<LauncherSnapshot> _waitReady(
    StartedHost host,
    InstanceRecord record, {
    required int generation,
    required bool stopOnTimeout,
  }) async {
    final watchedPort = record.port;
    final DateTime deadline = now().add(readyTimeout);
    while (true) {
      if (_generation != generation) {
        return const LauncherSnapshot.notRunning();
      }
      if (await _isReady(record)) {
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
      if (!await _owns(record)) {
        if (_generation != generation) {
          return const LauncherSnapshot.notRunning();
        }
        return _deadSnapshot(host, record);
      }
      if (!now().isBefore(deadline)) {
        if (stopOnTimeout) {
          await _terminate(record);
          await store.clearIf(record);
          return LauncherSnapshot(
            phase: LauncherPhase.failed,
            port: watchedPort,
            exePath: host.exePath,
            message: '宿主未在时限内就绪。\n${outputTail(host.output())}',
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
    InstanceRecord record,
  ) async {
    final watchedPort = record.port;
    await store.clearIf(record);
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

  Future<bool> _owns(InstanceRecord record) async =>
      await processes.owns(record.pid, record.exePath) &&
      (record.birth == null || processBirth?.call(record.pid) == record.birth);

  Future<bool> _listenerMatches(InstanceRecord record) async =>
      findListeningHost == null ||
      await findListeningHost!(record.port, record.exePath) == record.pid;

  Future<bool> _isReady(InstanceRecord record) async =>
      await _owns(record) &&
      await _listenerMatches(record) &&
      await ready.isReady(record.port) &&
      await _listenerMatches(record) &&
      await _owns(record);

  Future<InstanceRecord?> _listeningRecord(String exe) async {
    final pid = await findListeningHost?.call(port, exe);
    if (pid == null) return null;
    final birth = processBirth?.call(pid);
    if (processBirth != null && birth == null) return null;
    final record = InstanceRecord(
      pid: pid,
      port: port,
      exePath: exe,
      birth: birth,
      launchId: await readLaunchId?.call(port, pid),
    );
    return await _owns(record) && await _listenerMatches(record)
        ? record
        : null;
  }

  /// 旧记录只参与身份核对；迁移时保留共享文件，由各安装分别写新记录。
  Future<InstanceRecord?> _currentRecord(String exe) async {
    final record = await store.read();
    final matches =
        record != null &&
        record.port == port &&
        sameProcessPath(record.exePath, exe);
    final listener = await _listeningRecord(exe);
    if (listener != null) {
      if (matches &&
          record.pid == listener.pid &&
          record.birth == listener.birth &&
          listener.launchId == null) {
        return record;
      }
      if (record == null || !record.sameInstance(listener)) {
        await store.write(listener);
      }
      return listener;
    }
    if (!matches) return null;
    if (await _owns(record)) {
      if (findListeningHost == null ||
          record.birth != null && await occupants.describe(port) == null) {
        return record;
      }
    } else {
      await store.clearIf(record);
    }
    return null;
  }

  LauncherSnapshot _busy(String occupant) => LauncherSnapshot(
    phase: LauncherPhase.portBusy,
    port: port,
    message: '$occupant。请释放端口，或用 --port 指定其他端口。',
  );

  LauncherSnapshot _readyFrom(InstanceRecord record, String message) {
    _selected = record;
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

  Future<void> _waitForExit(InstanceRecord record) async {
    final deadline = now().add(const Duration(seconds: 5));
    while (await _owns(record) && now().isBefore(deadline)) {
      await pause();
    }
  }

  Future<void> _terminate(InstanceRecord record) async {
    if (!await _owns(record)) return;
    final process = processes;
    if (process is OwnedHostStop) {
      await (process as OwnedHostStop).stopOwned(
        record.pid,
        record.exePath,
        record.birth,
      );
    } else {
      await process.stop(record.pid);
    }
    await _waitForExit(record);
    if (await _owns(record)) throw StateError('宿主进程仍在运行');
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
