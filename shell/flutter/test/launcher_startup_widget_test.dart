import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/launcher/controller.dart';
import 'package:live2d_ai_shell/launcher/function_packages.dart';
import 'package:live2d_ai_shell/launcher/host_port.dart';
import 'package:live2d_ai_shell/launcher_main.dart';

import 'launcher_state_test.dart'
    show FakeLocator, FakeOccupant, FakeProcesses, FakeReady;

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
}

class _Packages extends FunctionPackageInstaller {
  _Packages(int port, this.fails) : super(port: port, baseDir: 'test');

  final bool Function() fails;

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
    'desk-pet': (ready: false, issue: null),
  };

  @override
  Future<void> retry(String id, {String? model}) async {
    if (fails()) throw StateError('测试：模型文件缺失');
  }
}
