/// Flutter Desktop 启动器入口。
///
/// 宿主就绪后，在当前窗口打开完整界面。
/// 构建：`flutter build windows -t lib/launcher_main.dart`。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';

import 'launcher/config_dir.dart';
import 'launcher/launcher_io.dart';
import 'chat/chat_session.dart';
import 'data/chat_archive_file.dart';
import 'launcher/phase.dart';
import 'main.dart' show Live2DShellApp;
import 'launcher/session_client.dart';
import 'ui/theme.dart';

/// 句柄活着，语义树才不会被收回。让读屏和 Windows 自动化能看到界面控件。
SemanticsHandle? _semanticsKeepAlive;

final ThemeData _startupTheme = ThemeData(
  fontFamily: kAppFontFamily,
  fontFamilyFallback: kAppFontFamilyFallback,
);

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
  final portText =
      _arg(entryArgs, '--port') ?? Platform.environment['LIVE2D_AI_PORT'];
  final port = int.tryParse(portText ?? '');
  if (portText != null && (port == null || port < 1 || port > 65535)) {
    runApp(
      MaterialApp(
        theme: _startupTheme,
        home: const Scaffold(body: Center(child: Text('宿主端口须在 1 到 65535 之间'))),
      ),
    );
    return;
  }
  final diagnostic =
      ['--say', '--out', '--llm', '--tts'].any(entryArgs.contains) ||
      [
        'LIVE2D_AI_SAY',
        'LIVE2D_AI_OUT',
        'LIVE2D_AI_LLM',
        'LIVE2D_AI_TTS',
      ].any(Platform.environment.containsKey);
  if (diagnostic) {
    final session = _sessionFromArgs(entryArgs);
    unawaited(
      _runSession(
        session,
        entryArgs,
      ).then((_) => exit(0), onError: (Object _) => exit(1)),
    );
    return;
  }
  runApp(DesktopStartup(port: port));
}

class DesktopStartup extends StatefulWidget {
  const DesktopStartup({required this.port, super.key});

  final int? port;

  @override
  State<DesktopStartup> createState() => _DesktopStartupState();
}

class _DesktopStartupState extends State<DesktopStartup> {
  late final _controller = buildDesktopController(requestedPort: widget.port);
  bool _starting = true;
  String? _error;
  Live2DShellApp? _app;

  @override
  void initState() {
    super.initState();
    unawaited(_start());
  }

  Future<void> _start() async {
    setState(() {
      _starting = true;
      _error = null;
    });
    try {
      await _controller.start();
      final current = _controller.snapshot;
      if (current.phase != LauncherPhase.ready || current.port == null) {
        if (mounted) setState(() => _error = current.message);
        return;
      }
      final configDirectory = chooseConfigDir(
        exePath: current.exePath,
        env: Platform.environment,
        writable: directoryIsWritable,
      );
      if (configDirectory == null) throw StateError('找不到本机配置目录');
      final archive =
          SessionHistoryFile.desktop() ??
          SessionHistoryFile(
            File('$configDirectory/home/native-chat-history.json'),
          );
      ChatSessionStore sessions;
      try {
        sessions = await archive.load();
      } catch (_) {
        sessions = ChatSessionStore.empty()..markArchiveUnreadable();
      }
      if (!mounted) return;
      setState(() {
        _app = Live2DShellApp(
          host: Uri.http('127.0.0.1:${current.port}'),
          configDirectory: configDirectory,
          archive: archive,
          sessions: sessions,
        );
      });
    } catch (error) {
      if (mounted) setState(() => _error = '$error');
    } finally {
      if (mounted) setState(() => _starting = false);
    }
  }

  @override
  Widget build(BuildContext context) =>
      _app ??
      MaterialApp(
        title: 'Live2D Ai',
        theme: _startupTheme,
        home: Scaffold(
          body: Center(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                if (_starting) const CircularProgressIndicator(),
                const SizedBox(height: 16),
                Text(_error ?? '正在连接本地宿主…'),
                if (_error != null)
                  TextButton(onPressed: _start, child: const Text('重试')),
              ],
            ),
          ),
        ),
      );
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
