import 'dart:async';
import 'dart:ui' show AppExitResponse;

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/launcher/controller.dart';
import 'package:live2d_ai_shell/launcher/function_packages.dart';
import 'package:live2d_ai_shell/launcher/host_port.dart';
import 'package:live2d_ai_shell/launcher/local_mods_store.dart';
import 'package:live2d_ai_shell/launcher_main.dart';

import 'launcher_state_test.dart'
    show FakeLocator, FakeOccupant, FakeProcesses, FakeReady, ManualClock;

void main() {
  late FakeProcesses processes;
  late LauncherController controller;
  late bool petFails;

  setUp(() {
    processes = FakeProcesses();
    petFails = true;
    controller = LauncherController(
      processes: processes,
      ready: FakeReady()..ok = true,
      occupants: FakeOccupant(),
      store: MemoryInstanceStore(),
      locator: FakeLocator(),
      functionPackageInstaller: (port) => _Packages(port, () => petFails),
    );
  });

  Future<void> open(WidgetTester tester) async {
    await tester.pumpWidget(
      DesktopStartup(
        port: 18080,
        autoStart: true,
        controller: controller,
        readHostStatus: (port) async {
          if (processes.alive.isEmpty) throw StateError('断开');
          return {'pid': processes.alive.single};
        },
      ),
    );
    await tester.pumpAndSettle();
  }

  testWidgets('日志按钮打开宿主实际报告的目录', (tester) async {
    const reported = 'D:/profile/logs/live2d-ai/logs';
    String? opened;
    await tester.pumpWidget(
      DesktopStartup(
        port: 18080,
        autoStart: true,
        controller: controller,
        readHostStatus: (_) async => {
          'pid': processes.alive.single,
          'log_dir': reported,
        },
        openLogDirectory: (path) async => opened = path,
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('打开日志目录'));
    await tester.pumpAndSettle();
    expect(opened, reported);
  });

  testWidgets('就绪后宿主死亡，收起就绪操作并提供重试', (tester) async {
    await open(tester);
    expect(find.text('开始对话'), findsOneWidget);
    processes.alive.clear();

    await tester.pump(const Duration(seconds: 1));
    await tester.pump(const Duration(seconds: 1));
    await tester.pumpAndSettle();

    expect(find.text('开始对话'), findsNothing);
    expect(find.text('管理功能包'), findsNothing);
    expect(find.text('重试'), findsOneWidget);
    await tester.tap(find.text('重试'));
    await tester.pumpAndSettle();
    expect(find.text('开始对话'), findsOneWidget);
    expect(processes.startCount, 2);
  });

  testWidgets('等实例锁时关窗可直接退出，释放锁后也不创建宿主', (tester) async {
    final release = Completer<void>();
    bool Function()? cancelled;
    var lockCalls = 0;
    controller = LauncherController(
      processes: processes,
      ready: FakeReady()..ok = true,
      occupants: FakeOccupant(),
      store: MemoryInstanceStore(),
      locator: FakeLocator(),
      withStartupLock: (action, {isCancelled}) async {
        lockCalls++;
        cancelled = isCancelled;
        await release.future;
        await action(); // 模拟关闭与成功拿锁同时发生。
      },
    );
    await tester.pumpWidget(
      DesktopStartup(port: 18080, autoStart: true, controller: controller),
    );
    expect(cancelled!(), isFalse);
    expect(processes.startCount, 0);

    AppExitResponse? response;
    final exit = tester.binding.handleRequestAppExit().then((value) {
      response = value;
    });
    await tester.pump();
    expect(response, AppExitResponse.exit);
    expect(cancelled!(), isTrue);
    expect(lockCalls, 1);

    release.complete();
    await exit;
    await tester.pumpAndSettle();
    expect(processes.startCount, 0);
    expect(processes.stopped, isEmpty);
  });

  for (final throws in [true, false]) {
    testWidgets('取消退出后继续轮询（关闭抛错=$throws）', (tester) async {
      final child = _CloseProcesses();
      final clock = ManualClock();
      Completer<void>? closeGate;
      var lockFails = false;
      var reads = 0;
      var petReady = false;
      controller = LauncherController(
        processes: child,
        ready: FakeReady()..ok = true,
        occupants: FakeOccupant(),
        store: MemoryInstanceStore(),
        locator: FakeLocator(),
        functionPackageInstaller: (port) =>
            _Packages(port, () => false, isReady: () => petReady),
        now: clock.call,
        pause: () async => clock.advance(const Duration(seconds: 1)),
        withStartupLock: (action, {isCancelled}) async {
          await closeGate?.future;
          if (lockFails) throw StateError('测试：文件锁被占用');
          await action();
        },
      );
      await tester.pumpWidget(
        DesktopStartup(
          port: 18080,
          autoStart: true,
          controller: controller,
          readHostStatus: (_) async {
            reads++;
            return {'pid': child.alive.single};
          },
        ),
      );
      await tester.pumpAndSettle();
      expect(reads, 1);
      expect(find.text('功能包 0 / 1 已就绪'), findsOneWidget);

      final gate = closeGate = Completer<void>();
      lockFails = throws;
      child.stopFails = !throws;
      final firstExit = tester.binding.handleRequestAppExit();
      await tester.pump(const Duration(seconds: 1));
      expect(reads, 1);
      gate.complete();
      expect(await firstExit, AppExitResponse.cancel);
      await tester.pump();
      expect(find.textContaining('测试：'), findsOneWidget);
      expect(child.alive, hasLength(1));

      closeGate = null;
      lockFails = child.stopFails = false;
      petReady = true;
      await tester.pump(const Duration(seconds: 1));
      await tester.pump(const Duration(seconds: 1));
      expect(reads, 3);
      expect(find.text('功能包 1 / 1 已就绪'), findsOneWidget);

      expect(await tester.binding.handleRequestAppExit(), AppExitResponse.exit);
      expect(child.alive, isEmpty);
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump(const Duration(seconds: 2));
      expect(reads, 3);
    });
  }

  testWidgets('桌宠操作错误在刷新成功后仍显示，直到重试成功', (tester) async {
    await open(tester);
    final action = find.widgetWithText(OutlinedButton, '重试桌宠');
    await tester.tap(action);
    await tester.pumpAndSettle();
    final error = find.textContaining('测试：模型文件缺失');
    expect(error, findsOneWidget);
    await tester.pump(const Duration(seconds: 1));
    expect(error, findsOneWidget);

    petFails = false;
    await tester.tap(action);
    await tester.pumpAndSettle();
    expect(error, findsNothing);
  });

  testWidgets('默认不自动启动宿主，允许先勾选本地 Mod 再手动启动', (tester) async {
    final store = _MemoryLocalModsStore();
    await tester.pumpWidget(
      DesktopStartup(
        port: 18080,
        controller: controller,
        localModsStore: store,
        readHostStatus: (_) async => {'pid': processes.alive.single},
      ),
    );
    await tester.pumpAndSettle();

    expect(processes.startCount, 0);
    expect(find.text('启动并开始对话'), findsOneWidget);
    expect(find.text('仅启动宿主'), findsOneWidget);
    expect(find.text('Live2D-Ai 桌宠'), findsOneWidget);

    await tester.tap(find.byType(Switch).first);
    await tester.pumpAndSettle();
    expect(store.enabled['desk-pet'], isFalse);

    await tester.tap(find.text('仅启动宿主'));
    await tester.pumpAndSettle();
    expect(processes.startCount, 1);
    expect(find.text('开始对话'), findsOneWidget);
  });
}

class _MemoryLocalModsStore extends LocalModsStore {
  _MemoryLocalModsStore() : super('memory');

  final Map<String, bool> enabled = {'desk-pet': true};

  @override
  Future<List<InstalledFunctionPackage>> listInstalled() async => [
    InstalledFunctionPackage(
      id: 'desk-pet',
      name: 'Live2D-Ai 桌宠',
      version: '2.0.0',
      enabled: enabled['desk-pet'] ?? false,
      selectable: true,
    ),
  ];

  @override
  Future<void> setEnabled(String modId, bool value) async {
    enabled[modId] = value;
  }
}

class _Packages extends FunctionPackageInstaller {
  _Packages(int port, this.fails, {this.isReady})
    : super(port: port, baseDir: 'test');

  final bool Function() fails;
  final bool Function()? isReady;

  @override
  Future<List<InstalledFunctionPackage>> listInstalled() async => const [
    InstalledFunctionPackage(
      id: 'desk-pet',
      name: '桌宠',
      version: '1',
      enabled: true,
      selectable: true,
    ),
  ];

  @override
  Future<Map<String, ({bool ready, String? issue})>> runtimeStatus() async => {
    'desk-pet': (ready: isReady?.call() ?? false, issue: null),
  };

  @override
  Future<void> retry(String id, {String? model}) async {
    if (fails()) throw StateError('测试：模型文件缺失');
  }
}

class _CloseProcesses extends FakeProcesses {
  bool stopFails = false;

  @override
  Future<void> stop(int pid) async {
    if (stopFails) throw StateError('测试：进程暂时无法停止');
    await super.stop(pid);
  }
}
