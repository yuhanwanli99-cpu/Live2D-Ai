import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/design/theme_id.dart';
import 'package:live2d_ai_shell/launcher/session_appearance.dart';
import 'package:live2d_ai_shell/launcher/session_stage.dart';
import 'package:live2d_ai_shell/ui/theme.dart';

void main() {
  test('原生舞台外观保存在配置目录并可重新读取', () async {
    final Directory root = await Directory.systemTemp.createTemp(
      'native-appearance-',
    );
    addTearDown(() => root.delete(recursive: true));
    final SessionAppearanceStore store = SessionAppearanceStore(root.path);
    expect(store.load().theme, AppThemeId.blue);

    await store.save(
      const SessionAppearance(
        theme: AppThemeId.white,
        backdrop: StageBackdrop.grid,
        imageOpacity: 0.35,
        showFps: false,
      ),
    );
    final SessionAppearance read = SessionAppearanceStore(root.path).load();
    expect(read.theme, AppThemeId.white);
    expect(read.backdrop, StageBackdrop.grid);
    expect(read.imageOpacity, 0.35);
    expect(read.showFps, isFalse);

    await store.save(const SessionAppearance(theme: AppThemeId.black));
    expect(store.load().theme, AppThemeId.black);
  });

  testWidgets('舞台缩放控制更新呈现并可复位', (WidgetTester tester) async {
    await tester.pumpWidget(
      MaterialApp(
        theme: buildAppTheme(AppThemeId.blue),
        home: const SessionStage(
          appearance: SessionAppearance(),
          avatar: Center(child: Text('本机模型')),
          ready: true,
          label: '已加载',
        ),
      ),
    );
    expect(find.text('100%'), findsOneWidget);

    await tester.tap(find.byTooltip('放大舞台'));
    await tester.pump();
    expect(find.text('110%'), findsOneWidget);
    await tester.tap(find.byTooltip('复位舞台'));
    await tester.pump();
    expect(find.text('100%'), findsOneWidget);
    expect(find.text('本机模型'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });
}
