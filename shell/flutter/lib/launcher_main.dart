/// Flutter Desktop 启动器入口。
///
/// 不引用会话壳，也不引用浏览器页面那套库。
/// 构建：`flutter build windows -t lib/launcher_main.dart`。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';

import 'launcher/config_dir.dart';
import 'launcher/launcher_io.dart';
import 'launcher/launcher_view.dart';
import 'launcher/session_appearance.dart';
import 'launcher/session_client.dart';
import 'launcher/session_view.dart';

/// 句柄活着，语义树才不会被收回。自动化和读屏都靠它找到「开始对话」。
SemanticsHandle? _semanticsKeepAlive;

void main(List<String> args) {
  final WidgetsBinding binding = WidgetsFlutterBinding.ensureInitialized();
  _semanticsKeepAlive = binding.ensureSemantics();
  if (_semanticsKeepAlive == null) {
    return;
  }
  // 参数由 windows/runner/main.cpp 的 set_dart_entrypoint_arguments 送进
  // main(List<String> args)。Platform.executableArguments 只是 VM flags，
  // 不含脚本参数，保留作回退。
  final List<String> entryArgs = args.isNotEmpty
      ? args
      : Platform.executableArguments;
  final bool sessionMode =
      entryArgs.contains('--session') ||
      Platform.environment['LIVE2D_AI_SESSION'] == '1';
  if (sessionMode) {
    final SessionController session = _sessionFromArgs(entryArgs);
    bool diagnosticsPending = true;
    final String? configDir = chooseConfigDir(
      exePath: Platform.resolvedExecutable,
      env: Platform.environment,
      writable: directoryIsWritable,
    );
    runApp(
      SessionApp(
        controller: session,
        appearanceStore: configDir == null
            ? null
            : SessionAppearanceStore(configDir),
        connect: () async {
          if (diagnosticsPending) {
            diagnosticsPending = false;
            await _runSession(session, entryArgs);
          } else {
            await ensureHostListening(session.port);
            await session.loadSettings();
            await session.connectEvents();
          }
        },
      ),
    );
    return;
  }
  final controller = buildDesktopController();
  runApp(LauncherApp(controller: controller));
  // 先出窗口（初始是未运行），再读记录。有存活宿主才接回。
  unawaited(controller.refresh());
}

SessionController _sessionFromArgs(List<String> args) {
  final Map<String, String> env = Platform.environment;
  return SessionController(
    port:
        _argInt(args, '--port') ??
        int.tryParse(env['LIVE2D_AI_PORT'] ?? '') ??
        18080,
    llmBase: _arg(args, '--llm') ?? env['LIVE2D_AI_LLM'],
    ttsBase: _arg(args, '--tts') ?? env['LIVE2D_AI_TTS'],
  );
}

/// 产品入口：只读现有设置、连事件流；不写盘、不自动发消息。
///
/// 诊断入口（--say / --out / --llm / --tts 任一出现）保留旧行为：自动写
/// dev_mode + 注入端点、可选发一轮并落 JSON——供回归脚本与 --out 使用。
Future<void> _runSession(SessionController session, List<String> args) async {
  final String? out =
      _arg(args, '--out') ?? Platform.environment['LIVE2D_AI_OUT'];
  final String? say =
      _arg(args, '--say') ?? Platform.environment['LIVE2D_AI_SAY'];
  final bool diagnostic =
      out != null ||
      say != null ||
      session.llmBase != null ||
      session.ttsBase != null;
  int? hostPid;
  try {
    hostPid = await ensureHostListening(session.port);
    if (diagnostic) {
      await session.saveSetting();
    } else {
      await session.enableLocalHistory();
    }
    await session.loadSettings();
    await session.connectEvents();
    if (say != null) {
      await session.say(say);
      await session.waitForClock(const Duration(seconds: 20));
      await session.say('再说一句');
      await session.waitForClock(const Duration(seconds: 20));
    }
    if (out != null) {
      await File(out).writeAsString(_sessionResult(session, null, hostPid));
    }
  } catch (error) {
    if (out != null) {
      await File(out).writeAsString(_sessionResult(session, '$error', hostPid));
    }
    rethrow;
  }
}

String _sessionResult(SessionController session, String? error, int? hostPid) {
  return jsonEncode(<String, Object?>{
    'settingSaved': session.settingSaved,
    'assistant': session.assistant,
    'textSeq': session.textSeq,
    'audioSeq': session.audioSeq,
    'petEnabled': session.petEnabled,
    'calls': session.calls,
    'hostStartedByEntry': hostPid != null,
    'hostPid': hostPid,
    'error': error,
  });
}

String? _arg(List<String> args, String name) {
  final int index = args.indexOf(name);
  if (index < 0 || index + 1 >= args.length) {
    return null;
  }
  return args[index + 1];
}

int? _argInt(List<String> args, String name) =>
    int.tryParse(_arg(args, name) ?? '');
