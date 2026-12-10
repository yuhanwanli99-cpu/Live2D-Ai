import 'dart:async';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/launcher/config_dir.dart';
import 'package:live2d_ai_shell/launcher/controller.dart';
import 'package:live2d_ai_shell/launcher/host_port.dart';
import 'package:live2d_ai_shell/launcher/instance_record.dart';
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

  _Rig() {
    controller = LauncherController(
      processes: processes,
      ready: ready,
      occupants: occupants,
      store: store,
      locator: locator,
      openSession: () async {
        opened += 1;
      },
      readyTimeout: const Duration(seconds: 3),
      now: clock.call,
      pause: () async {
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
    return StartedHost(pid: pid, exePath: exePath, output: () => text);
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
