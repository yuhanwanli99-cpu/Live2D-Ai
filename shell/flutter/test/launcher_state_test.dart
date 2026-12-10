import 'dart:async';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/launcher/config_dir.dart';
import 'package:live2d_ai_shell/launcher/controller.dart';
import 'package:live2d_ai_shell/launcher/host_port.dart';
import 'package:live2d_ai_shell/launcher/instance_record.dart';
import 'package:live2d_ai_shell/launcher/launcher_io.dart';
import 'package:live2d_ai_shell/launcher/phase.dart';
import 'package:live2d_ai_shell/launcher/port_listen.dart';

void main() {
  group('五种状态', () {
    late _Rig rig;

    setUp(() {
      rig = _Rig();
    });

    test('首次开始对话只启动一次，在就绪后才打开会话', () async {
      final gate = Completer<StartedHost>();
      rig.processes.gate = gate;
      rig.ready.ok = true;
      final pending = rig.controller.startConversation();
      await _untilPhase(rig.controller, LauncherPhase.starting);
      expect(rig.opened, 0);
      expect(rig.controller.canStartConversation, isFalse);
      await rig.controller.startConversation();

      rig.processes.aliveWith(7, 'D:/app/live2d-ai-desktop.exe');
      gate.complete(
        const StartedHost(
          pid: 7,
          exePath: 'D:/app/live2d-ai-desktop.exe',
          output: _emptyOutput,
        ),
      );
      await pending;

      expect(rig.processes.startCount, 1);
      expect(rig.opened, 1);
      expect(rig.controller.canStartConversation, isTrue);
    });

    test('已运行时接回同一个宿主并打开会话', () async {
      rig.store.record = const InstanceRecord(
        pid: 3,
        port: 18080,
        exePath: 'D:/app/live2d-ai-desktop.exe',
      );
      rig.processes.aliveWith(3, 'D:/app/live2d-ai-desktop.exe');
      rig.ready.ok = true;
      await rig.controller.startConversation();
      expect(rig.processes.startCount, 0);
      expect(rig.opened, 1);
    });

    test('另一安装的旧记录和监听者不会被接回或停止', () async {
      final other = const InstanceRecord(
        pid: 9,
        port: 18080,
        exePath: 'D:/other/host.exe',
      );
      final rig = _Rig(listener: (_) => null);
      rig.store.record = other;
      rig.processes.aliveWith(other.pid, other.exePath);
      rig.occupants.text = '端口由另一安装占用';
      rig.ready.ok = true;
      await rig.controller.start();
      expect(rig.controller.snapshot.phase, LauncherPhase.portBusy);
      await rig.controller.stop();
      await rig.controller.close();
      expect(rig.processes.alive, contains(other.pid));
      expect(rig.store.record, same(other));
      expect(rig.processes.startCount, 0);
    });

    test('旧记录与实际监听 PID 不一致时不显示就绪', () async {
      final rig = _Rig(listener: (_) => null);
      rig.store.record = const InstanceRecord(
        pid: 3,
        port: 18080,
        exePath: 'D:/app/live2d-ai-desktop.exe',
      );
      rig.processes.aliveWith(3, rig.locator.exe!);
      rig.occupants.text = '另一个进程正在监听';
      rig.ready.ok = true;
      await rig.controller.refresh();
      expect(rig.controller.snapshot.phase, LauncherPhase.portBusy);
      await rig.controller.stop();
      expect(rig.processes.stopped, isEmpty);
    });

    test('重启后刷新接回替身，原窗口可以关闭同一启动的替身', () async {
      int? listener = 40;
      final rig = _Rig(listener: (_) => listener);
      rig.ready.ok = true;
      await rig.controller.start();
      expect(rig.controller.startedPid, 40);
      await rig.processes.stop(40);
      listener = 41;
      rig.processes.aliveWith(41, rig.locator.exe!);
      await rig.controller.refresh();
      expect(rig.controller.snapshot.pid, 41);
      await rig.controller.close();
      expect(rig.processes.stopped, [40, 41]);
      expect(rig.store.record, isNull);
    });

    test('关闭接回窗口保留其他窗口创建的宿主', () async {
      final rig = _Rig(listener: (_) => 41);
      rig.ready.ok = true;
      rig.processes.aliveWith(41, rig.locator.exe!);
      await rig.controller.start();
      expect(rig.controller.snapshot.pid, 41);
      await rig.controller.close();
      expect(rig.processes.alive, contains(41));
    });

    test('创建调用未完成时关窗，等待返回并回收新进程', () async {
      final gate = Completer<StartedHost>();
      rig.processes.gate = gate;
      final pending = rig.controller.start();
      await _untilPhase(rig.controller, LauncherPhase.starting);
      expect(rig.processes.startCount, 1);
      var closed = false;
      final close = rig.controller.close().then((_) => closed = true);
      await Future<void>.delayed(Duration.zero);
      expect(closed, isFalse);
      final exe = rig.locator.exe!;
      rig.processes.aliveWith(42, exe);
      gate.complete(StartedHost(pid: 42, exePath: exe, output: _emptyOutput));
      await Future.wait([pending, close]);
      expect(rig.processes.stopped, [42]);
      expect(rig.store.record, isNull);
    });

    test('等实例锁超时显示占用提示，释放后重试可正常启动', () async {
      var locked = true;
      final rig = _Rig(
        lock: (action, {isCancelled}) async {
          if (locked) throw const StartupLockTimeout();
          await action();
        },
      );
      rig.ready.ok = true;
      await rig.controller.start();
      expect(rig.controller.snapshot.phase, LauncherPhase.failed);
      expect(rig.controller.snapshot.message, contains('请稍后重试'));
      expect(rig.processes.startCount, 0);

      locked = false;
      await rig.controller.start();
      expect(rig.controller.snapshot.phase, LauncherPhase.ready);
      expect(rig.processes.startCount, 1);
    });

    for (final listening in [false, true]) {
      test('有 PID、监听=$listening、尚未就绪时关窗回收', () async {
        final probe = Completer<void>();
        final rig = _Rig(
          listener: (_) => listening ? 40 : null,
          pause: () => probe.future,
        );
        final pending = rig.controller.start();
        while (rig.controller.startedPid == null) {
          await Future<void>.delayed(Duration.zero);
        }
        final close = rig.controller.close();
        probe.complete();
        await Future.wait([pending, close]);
        expect(rig.processes.stopped, [40]);
        expect(rig.store.record, isNull);
      });
    }

    test('宿主启动失败时保留提示，可重试且不会打开会话', () async {
      rig.occupants.text = '端口已被占用';
      await rig.controller.startConversation();
      expect(rig.controller.snapshot.phase, LauncherPhase.portBusy);
      expect(rig.opened, 0);
      expect(rig.controller.canStartConversation, isTrue);
    });

    test('打开时没有记录，停在未运行', () async {
      expect(rig.controller.snapshot.phase, LauncherPhase.idle);
      expect(rig.controller.snapshot.phaseLabel, '未运行');
      expect(rig.controller.snapshot.canStart, isTrue);
      expect(rig.controller.snapshot.canStop, isFalse);
      await rig.controller.refresh();
      expect(rig.controller.snapshot.phase, LauncherPhase.idle);
      expect(rig.processes.startCount, 0);
    });

    test('记录里的进程还在且就绪，接回同一份', () async {
      rig.store.record = const InstanceRecord(
        pid: 3,
        port: 18080,
        exePath: 'D:/app/live2d-ai-desktop.exe',
      );
      rig.processes.aliveWith(3, 'D:/app/live2d-ai-desktop.exe');
      rig.ready.ok = true;

      await rig.controller.refresh();

      expect(rig.controller.snapshot.phase, LauncherPhase.ready);
      expect(rig.controller.snapshot.phaseLabel, '就绪');
      expect(rig.controller.snapshot.pid, 3);
      expect(rig.controller.snapshot.message, '已接回正在运行的宿主');
      expect(rig.processes.startCount, 0);
    });

    test('记录里的进程已经不在，清掉记录并回到未运行', () async {
      rig.store.record = const InstanceRecord(
        pid: 3,
        port: 18080,
        exePath: 'D:/app/live2d-ai-desktop.exe',
      );

      await rig.controller.refresh();

      expect(rig.controller.snapshot.phase, LauncherPhase.idle);
      expect(rig.store.record, isNull);
    });

    test('记录里的 pid 被别的程序复用时不接回，也不结束它', () async {
      rig.store.record = const InstanceRecord(
        pid: 3,
        port: 18080,
        exePath: 'D:/app/live2d-ai-desktop.exe',
      );
      rig.processes.aliveWith(3, 'C:/Windows/System32/notepad.exe');

      await rig.controller.refresh();

      expect(rig.controller.snapshot.phase, LauncherPhase.idle);
      expect(rig.store.record, isNull);
      expect(rig.processes.stopped, isEmpty);
      expect(rig.processes.alive, contains(3));
    });

    test('停止前核对身份：过期记录不误杀复用 pid 的进程', () async {
      rig.store.record = const InstanceRecord(
        pid: 3,
        port: 18080,
        exePath: 'D:/app/live2d-ai-desktop.exe',
      );
      rig.processes.aliveWith(3, 'D:/app/live2d-ai-desktop.exe');
      rig.ready.ok = true;
      await rig.controller.refresh();
      expect(rig.controller.snapshot.phase, LauncherPhase.ready);

      // 宿主退出后，同一个 pid 已被别的程序复用。
      rig.processes.exeByPid[3] = 'C:/Windows/System32/notepad.exe';

      await rig.controller.stop();

      expect(rig.processes.stopped, isEmpty);
      expect(rig.processes.alive, contains(3));
      expect(rig.controller.snapshot.phase, LauncherPhase.idle);
      expect(rig.controller.snapshot.message, contains('未结束其他进程'));
      expect(rig.store.record, isNull);
    });

    test('点启动会经过启动中，就绪后记下 pid', () async {
      final Completer<StartedHost> gate = Completer<StartedHost>();
      rig.processes.gate = gate;
      rig.ready.ok = true;
      final Future<void> pending = rig.controller.start();
      await _untilPhase(rig.controller, LauncherPhase.starting);
      expect(rig.controller.snapshot.phaseLabel, '启动中');
      expect(rig.controller.snapshot.canStart, isFalse);

      rig.processes.aliveWith(7, 'D:/app/live2d-ai-desktop.exe');
      gate.complete(
        const StartedHost(
          pid: 7,
          exePath: 'D:/app/live2d-ai-desktop.exe',
          output: _emptyOutput,
        ),
      );
      await pending;

      expect(rig.controller.snapshot.phase, LauncherPhase.ready);
      expect(rig.controller.snapshot.phaseLabel, '就绪');
      expect(rig.controller.snapshot.pid, 7);
      expect(rig.store.record?.port, defaultHostPort);
      expect(rig.store.record?.exePath, 'D:/app/live2d-ai-desktop.exe');
    });

    test('端口已被占用时不拉起第二份，窗口留下原因', () async {
      rig.occupants.text = '端口 18080 已被占用（pid 9，进程 other.exe）';

      await rig.controller.start();

      expect(rig.controller.snapshot.phase, LauncherPhase.portBusy);
      expect(rig.controller.snapshot.phaseLabel, '端口占用');
      expect(rig.controller.snapshot.message, contains('other.exe'));
      expect(rig.controller.snapshot.canStart, isTrue);
      expect(rig.processes.startCount, 0);
      expect(rig.store.record, isNull);
    });

    test('宿主因绑定失败退出，记成端口占用', () async {
      rig.processes.dieOnStart = true;
      rig.processes.output = '绑定 127.0.0.1:18080 失败: Address already in use';

      await rig.controller.start();

      expect(rig.controller.snapshot.phase, LauncherPhase.portBusy);
      expect(rig.controller.snapshot.message, contains('绑定失败'));
      expect(rig.store.record, isNull);
    });

    test('宿主退出且不是端口问题，记成启动失败', () async {
      rig.processes.dieOnStart = true;
      rig.processes.output = '配置目录不可写';

      await rig.controller.start();

      expect(rig.controller.snapshot.phase, LauncherPhase.failed);
      expect(rig.controller.snapshot.phaseLabel, '启动失败');
      expect(rig.controller.snapshot.message, contains('配置目录不可写'));
      expect(rig.controller.snapshot.canStart, isTrue);
    });

    test('找不到宿主程序时失败，启动器还在', () async {
      rig.locator.exe = null;

      await rig.controller.start();

      expect(rig.controller.snapshot.phase, LauncherPhase.failed);
      expect(rig.controller.snapshot.message, contains('找不到宿主程序'));
      expect(rig.processes.startCount, 0);
    });

    test('超时未就绪则结束这次尝试', () async {
      rig.ready.ok = false;

      await rig.controller.start();

      expect(rig.controller.snapshot.phase, LauncherPhase.failed);
      expect(rig.controller.snapshot.message, contains('未在时限内就绪'));
      expect(rig.processes.stopped, isNotEmpty);
      expect(rig.store.record, isNull);
    });

    test('停止只结束记下的那一份，端口释放后回到未运行', () async {
      rig.ready.ok = true;
      await rig.controller.start();
      final int pid = rig.controller.snapshot.pid!;

      await rig.controller.stop();

      expect(rig.processes.stopped, <int>[pid]);
      expect(rig.controller.snapshot.phase, LauncherPhase.idle);
      expect(rig.controller.snapshot.phaseLabel, '未运行');
      expect(rig.store.record, isNull);
    });
  });

  group('配置目录沿用宿主的优先级', () {
    test('HOME 在 exe 目录之前', () {
      final List<String> dirs = configDirCandidates(
        exePath: 'D:/app/live2d-ai-desktop.exe',
        env: const <String, String>{'HOME': 'C:/Users/a'},
      );
      expect(dirs.first, 'C:/Users/a/.config/live2d-ai');
      expect(dirs, contains('D:/app'));
    });

    test('WSL 网络路径不当锚点，退到 APPDATA', () {
      final String? dir = chooseConfigDir(
        exePath: r'\\wsl$\Ubuntu\home\skystar\live2d-ai-desktop.exe',
        env: const <String, String>{'APPDATA': 'C:/Users/a/AppData/Roaming'},
        writable: (_) => true,
      );
      expect(dir, 'C:/Users/a/AppData/Roaming/live2d-ai');
    });

    test('第一个不可写就跳过', () {
      final String? dir = chooseConfigDir(
        exePath: 'D:/app/live2d-ai-desktop.exe',
        env: const <String, String>{
          'HOME': 'C:/Users/a',
          'APPDATA': 'C:/Users/a/AppData/Roaming',
        },
        writable: (String path) => path.startsWith('C:/Users/a/AppData'),
      );
      expect(dir, 'C:/Users/a/AppData/Roaming/live2d-ai');
    });

    test('没有任何绝对锚点就不给相对路径', () {
      expect(
        chooseConfigDir(
          env: const <String, String>{'HOME': 'relative'},
          writable: (_) => true,
        ),
        isNull,
      );
    });
  });

  group('记录和端口文本', () {
    test('记录往返，坏 JSON 丢掉', () {
      const InstanceRecord record = InstanceRecord(
        pid: 4,
        port: 18080,
        exePath: 'D:/app/live2d-ai-desktop.exe',
      );
      expect(InstanceRecord.tryParse(record.encode())?.pid, 4);
      expect(InstanceRecord.tryParse('{'), isNull);
      expect(
        InstanceRecord.tryParse('{"pid":0,"port":18080,"exe":"a"}'),
        isNull,
      );
    });

    test('同一 PID 新启动代次替换后，旧窗口不能删掉新记录', () async {
      final dir = await Directory.systemTemp.createTemp('launcher-record-');
      addTearDown(() => dir.delete(recursive: true));
      final file = File('${dir.path}/host.json');
      final store = FileInstanceStore(file);
      const old = InstanceRecord(
        pid: 4,
        port: 18080,
        exePath: 'D:/A/host.exe',
        birth: 1,
      );
      const next = InstanceRecord(
        pid: 4,
        port: 18080,
        exePath: 'D:/A/host.exe',
        birth: 2,
      );
      await store.write(old);
      final expected = (await store.read())!;
      await store.write(next);
      await store.clearIf(expected);
      expect((await store.read())!.birth, 2);
      await file.writeAsString('{');
      expect(await store.read(), isNull);
      expect(await file.exists(), isTrue);
    });

    test('安装记录与锁的键统一路径格式并区分副本与端口', () {
      final a = installationInstanceKey('D:/App/host.exe', 18080);
      expect(installationInstanceKey(r'D:\APP\host.exe', 18080), a);
      expect(installationInstanceKey('D:/App/host.exe', 18081), isNot(a));
      expect(installationInstanceKey('D:/Other/host.exe', 18080), isNot(a));
    });

    test('日志回退的优先顺序和宿主一致', () {
      const exe = 'D:/App/host.exe';
      expect(
        chooseLogDir(
          exePath: exe,
          env: {
            'XDG_DATA_HOME': 'D:/new',
            'HOME': 'D:/home',
            'LOCALAPPDATA': 'D:/local',
          },
        ),
        'D:/new/live2d-ai/logs',
      );
      expect(
        chooseLogDir(
          exePath: exe,
          env: {'XDG_DATA_HOME': 'relative', 'HOME': 'D:/home'},
        ),
        'D:/home/.local/share/live2d-ai/logs',
      );
      expect(
        chooseLogDir(exePath: exe, env: {'LOCALAPPDATA': 'D:/local'}),
        'D:/App/logs',
      );
      expect(
        chooseLogDir(exePath: null, env: {'LOCALAPPDATA': 'D:/local'}),
        'D:/local/live2d-ai/logs',
      );
    });

    test('netstat 点出占用者和进程名', () {
      const String netstat = '''
  TCP    127.0.0.1:18080    0.0.0.0:0    LISTENING    9
  TCP    0.0.0.0:80         0.0.0.0:0    LISTENING    4
''';
      final ListenerHit? hit = listenerOnPort(netstat, 18080);
      expect(hit?.pid, 9);
      expect(
        occupantMessage(
          port: 18080,
          hit: hit!,
          imageName: imageNameFromTasklist(
            '"other.exe","9","Console","1","1 K"\n',
            9,
          ),
        ),
        '端口 18080 已被占用（pid 9，进程 other.exe）',
      );
    });

    test('进程路径比较统一大小写和分隔符', () {
      expect(
        sameProcessPath(
          r'D:\App\live2d-ai-desktop.exe',
          'd:/app/live2d-ai-desktop.exe',
        ),
        isTrue,
      );
      expect(
        sameProcessPath(
          r'\\?\D:\App\live2d-ai-desktop.exe',
          'D:/App/live2d-ai-desktop.exe',
        ),
        isTrue,
      );
      expect(
        sameProcessPath(
          'C:/Windows/notepad.exe',
          'D:/App/live2d-ai-desktop.exe',
        ),
        isFalse,
      );
      expect(sameProcessPath('', 'D:/App/live2d-ai-desktop.exe'), isFalse);
    });
  });

  test('启动器复用完整界面且移除浏览器库', () {
    final List<File> files = <File>[
      ...Directory('lib/launcher').listSync().whereType<File>(),
      File('lib/launcher_main.dart'),
    ];
    expect(
      File("lib/launcher_main.dart").readAsStringSync(),
      contains("Live2DShellApp("),
    );
    expect(files, isNotEmpty);
    for (final File file in files) {
      final String text = file.readAsStringSync();
      expect(text.contains("import 'package:web"), isFalse, reason: file.path);
      expect(text.contains('dart:html'), isFalse, reason: file.path);
      expect(text.contains('live2d_host_web'), isFalse, reason: file.path);
      expect(text.contains('SessionApp('), isFalse, reason: file.path);
    }
  });
}

String _emptyOutput() => '';

Future<void> _untilPhase(LauncherController controller, LauncherPhase phase) {
  if (controller.snapshot.phase == phase) return Future<void>.value();
  final Completer<void> done = Completer<void>();
  late void Function() listener;
  listener = () {
    if (controller.snapshot.phase != phase || done.isCompleted) return;
    controller.removeListener(listener);
    done.complete();
  };
  controller.addListener(listener);
  return done.future.timeout(const Duration(seconds: 2));
}

class _Rig {
  int opened = 0;

  _Rig({
    int? Function(int)? listener,
    Future<void> Function()? pause,
    StartupLock? lock,
  }) {
    controller = LauncherController(
      processes: processes,
      ready: ready,
      occupants: occupants,
      store: store,
      locator: locator,
      withStartupLock: lock,
      findListeningHost: listener == null
          ? null
          : (port, _) async => listener(port),
      readLaunchId: (port, pid) async => 'launch-A',
      openSession: () async {
        opened += 1;
      },
      readyTimeout: const Duration(seconds: 3),
      now: clock.call,
      pause:
          pause ??
          () async {
            clock.advance(const Duration(seconds: 1));
          },
    );
  }

  final ManualClock clock = ManualClock();
  final FakeProcesses processes = FakeProcesses();
  final FakeReady ready = FakeReady();
  final FakeOccupant occupants = FakeOccupant();
  final MemoryInstanceStore store = MemoryInstanceStore();
  final FakeLocator locator = FakeLocator();
  late final LauncherController controller;
}

class ManualClock {
  DateTime current = DateTime.utc(2026, 1, 1);

  DateTime call() => current;

  void advance(Duration delta) {
    current = current.add(delta);
  }
}

class FakeProcesses implements HostProcessPort {
  final Set<int> alive = <int>{};
  final Map<int, String> exeByPid = <int, String>{};
  final List<int> stopped = <int>[];
  int startCount = 0;
  int nextPid = 40;
  String output = '';
  bool dieOnStart = false;
  Completer<StartedHost>? gate;

  void aliveWith(int pid, String exePath) {
    alive.add(pid);
    exeByPid[pid] = exePath;
  }

  @override
  Future<bool> isAlive(int pid) async => alive.contains(pid);

  @override
  Future<bool> owns(int pid, String exePath) async {
    if (!alive.contains(pid)) return false;
    final String? actual = exeByPid[pid];
    return actual != null && sameProcessPath(actual, exePath);
  }

  @override
  Future<StartedHost> start({
    required String exePath,
    required int port,
  }) async {
    startCount += 1;
    if (gate != null) return gate!.future;
    final int pid = nextPid;
    nextPid += 1;
    if (!dieOnStart) aliveWith(pid, exePath);
    final String text = output;
    return StartedHost(
      pid: pid,
      exePath: exePath,
      output: () => text,
      launchId: 'launch-A',
    );
  }

  @override
  Future<void> stop(int pid) async {
    stopped.add(pid);
    alive.remove(pid);
  }
}

class FakeReady implements ReadyProbe {
  bool ok = false;

  @override
  Future<bool> isReady(int port) async => ok;
}

class FakeOccupant implements OccupantLookup {
  String? text;

  @override
  Future<String?> describe(int port) async => text;
}

class FakeLocator implements HostLocator {
  String? exe = 'D:/app/live2d-ai-desktop.exe';

  @override
  Future<String?> findExe() async => exe;
}
