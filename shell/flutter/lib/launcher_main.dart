/// Flutter Desktop 启动器入口。
///
/// 不引用会话壳，也不引用浏览器页面那套库。
/// 构建：`flutter build windows -t lib/launcher_main.dart`。
library;

import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';

import 'launcher/launcher_io.dart';
import 'launcher/launcher_view.dart';
import 'launcher/session_view.dart';

/// 句柄活着，语义树才不会被收回。自动化和读屏都靠它找到「启动」。
SemanticsHandle? _semanticsKeepAlive;

void main() {
  final WidgetsBinding binding = WidgetsFlutterBinding.ensureInitialized();
  _semanticsKeepAlive = binding.ensureSemantics();
  if (_semanticsKeepAlive == null) {
    return;
  }
  if (Platform.executableArguments.contains('--session')) {
    runApp(const SessionApp());
    return;
  }
  final controller = buildDesktopController();
  runApp(LauncherApp(controller: controller));
  // 先出窗口（初始是未运行），再读记录。有存活宿主才接回。
  unawaited(controller.refresh());
}
