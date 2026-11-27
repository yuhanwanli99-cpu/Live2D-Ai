import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/launcher/launcher_view.dart';
import 'package:live2d_ai_shell/launcher/phase.dart';
import 'package:live2d_ai_shell/ui/theme.dart';

void main() {
  testWidgets('五种状态都有对应中文', (WidgetTester tester) async {
    for (final LauncherPhase phase in LauncherPhase.values) {
      final LauncherSnapshot snapshot = LauncherSnapshot(
        phase: phase,
        message: '说明',
        port: phase == LauncherPhase.idle ? null : 18080,
        pid: phase == LauncherPhase.idle ? null : 4,
      );
      await tester.pumpWidget(
        MaterialApp(
          theme: buildAppTheme(),
          home: LauncherView(
            snapshot: snapshot,
            onStart: () async {},
            onStop: () async {},
          ),
        ),
      );
      expect(find.text(snapshot.phaseLabel), findsOneWidget);
    }
  });

  testWidgets('未运行可启动，占用可重试，就绪可停止', (WidgetTester tester) async {
    await _pump(tester, const LauncherSnapshot.notRunning());
    expect(find.text('启动'), findsOneWidget);
    expect(find.text('停止'), findsNothing);

    await _pump(
      tester,
      const LauncherSnapshot(
        phase: LauncherPhase.portBusy,
        port: 18080,
        message: '端口 18080 已被占用（pid 9，进程 other.exe）',
      ),
    );
    expect(find.text('重试'), findsOneWidget);
    expect(find.text('端口占用'), findsOneWidget);
    expect(find.text('停止'), findsNothing);

    await _pump(
      tester,
      const LauncherSnapshot(
        phase: LauncherPhase.ready,
        pid: 4,
        port: 18080,
        message: '宿主已就绪',
      ),
    );
    expect(find.text('停止'), findsOneWidget);
    expect(find.text('打开会话'), findsNothing);
    expect(find.text('启动'), findsNothing);
    expect(find.text('关闭本窗口不会停止宿主。'), findsOneWidget);
  });

  testWidgets('就绪时打开会话走启动器给出的入口', (WidgetTester tester) async {
    var opened = 0;
    await tester.pumpWidget(
      MaterialApp(
        theme: buildAppTheme(),
        home: LauncherView(
          snapshot: const LauncherSnapshot(
            phase: LauncherPhase.ready,
            pid: 4,
            port: 18080,
            message: '宿主已就绪',
          ),
          onStart: () async {},
          onStop: () async {},
          onOpenSession: () async {
            opened += 1;
          },
        ),
      ),
    );
    await tester.tap(find.text('打开会话'));
    await tester.pump();
    expect(opened, 1);
  });
}

Future<void> _pump(WidgetTester tester, LauncherSnapshot snapshot) {
  return tester.pumpWidget(
    MaterialApp(
      theme: buildAppTheme(),
      home: LauncherView(
        snapshot: snapshot,
        onStart: () async {},
        onStop: () async {},
      ),
    ),
  );
}
