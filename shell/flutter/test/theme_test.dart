import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/ui/theme.dart';

void main() {
  final ThemeData theme = buildAppTheme();

  void expectWindowsFonts(TextTheme text) {
    for (final TextStyle? style in <TextStyle?>[
      text.bodyMedium,
      text.bodySmall,
      text.titleMedium,
      text.labelLarge,
    ]) {
      expect(style?.fontFamily, 'Microsoft YaHei UI');
      expect(style?.fontFamilyFallback, <String>[
        'Microsoft YaHei',
        'Segoe UI',
        'Segoe UI Symbol',
        'Segoe UI Emoji',
      ]);
    }
  }

  test('正文、标题和标签使用 Windows 系统字体', () {
    expectWindowsFonts(theme.textTheme);
    expectWindowsFonts(theme.primaryTextTheme);
  });

  test('CJK 本地化保留 Windows 系统字体和回退顺序', () {
    final TextTheme dense = theme.typography.geometryThemeFor(
      ScriptCategory.dense,
    );
    final ThemeData localized = ThemeData.localize(theme, dense);
    expectWindowsFonts(localized.textTheme);
    expectWindowsFonts(localized.primaryTextTheme);
  });

  test('发布清单没有声明 WOFF2 字体', () {
    final String pubspec = File('pubspec.yaml').readAsStringSync();
    expect(pubspec, isNot(contains('.woff2')));
  });

  test('是深色 Material 3（与设计基线一致）', () {
    expect(theme.brightness, Brightness.dark);
    expect(theme.useMaterial3, isTrue);
  });
}
