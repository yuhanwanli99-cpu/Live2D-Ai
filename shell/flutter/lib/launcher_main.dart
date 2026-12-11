/// Flutter Desktop 启动器入口。
///
/// 宿主就绪后，在当前窗口打开完整界面。
/// 构建：`flutter build windows -t lib/launcher_main.dart`。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui' show AppExitResponse;

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:http/http.dart' as http;

import 'launcher/config_dir.dart';
import 'launcher/controller.dart';
import 'launcher/function_packages.dart';
import 'launcher/function_packages_dialog.dart';
import 'launcher/launcher_io.dart';
import 'launcher/launcher_view.dart';
import 'api/diagnostics_api.dart';
import 'design/theme_id.dart';
import 'settings/settings_sections.dart';
import 'chat/chat_session.dart';
import 'launcher/phase.dart';
import 'main.dart' show Live2DShellApp;
import 'launcher/session_client.dart';
import 'ui/theme.dart';

/// 句柄活着，语义树才不会被收回。让读屏和 Windows 自动化能看到界面控件。
SemanticsHandle? _semanticsKeepAlive;

final ThemeData _startupTheme = buildAppTheme(AppThemeId.blue);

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
  runApp(
    DesktopStartup(port: port, directSession: entryArgs.contains('--session')),
  );
}

class DesktopStartup extends StatefulWidget {
  const DesktopStartup({
    required this.port,
    this.directSession = false,
    this.controller,
    this.readHostStatus,
    this.openLogDirectory,
    super.key,
  });

  final int? port;
  final bool directSession;
  final LauncherController? controller;
  final Future<Map<String, Object?>> Function(int port)? readHostStatus;
  final Future<void> Function(String path)? openLogDirectory;

  @override
  State<DesktopStartup> createState() => _DesktopStartupState();
}

class _DesktopStartupState extends State<DesktopStartup> {
  late final LauncherController _controller =
      widget.controller ?? buildDesktopController(requestedPort: widget.port);
  bool _starting = true;
  bool _reading = false;
  bool _retryingPet = false;
  String? _error;
  String? _modError;
  String? _petError;
  String? _logError;
  int _statusFailures = 0;
  bool _recovering = false;
  bool _closing = false;
  Live2DShellApp? _app;
  Timer? _poll;
  AppLifecycleListener? _lifecycle;
  Map<String, Object?> _hostStatus = const {};
  List<InstalledFunctionPackage> _packages = const [];
  Map<String, ({bool ready, String? issue})> _runtime = const {};

  @override
  void initState() {
    super.initState();
    _lifecycle = AppLifecycleListener(
      onExitRequested: () async {
        _closing = true;
        try {
          await _controller.close();
        } catch (error) {
          return _cancelExit('关闭宿主失败：$error');
        }
        if (_controller.startedPid != null &&
            _controller.snapshot.phase == LauncherPhase.failed) {
          return _cancelExit(_controller.snapshot.message);
        }
        return AppExitResponse.exit;
      },
    );
    unawaited(_start());
  }

  AppExitResponse _cancelExit(String message) {
    _closing = false;
    if (mounted) {
      setState(() {
        _error = message;
        _recovering = _controller.snapshot.phase != LauncherPhase.ready;
      });
      if (!widget.directSession && _app == null) _ensurePolling();
    }
    return AppExitResponse.cancel;
  }

  void _ensurePolling() {
    _poll ??= Timer.periodic(const Duration(seconds: 1), (_) {
      unawaited(_readStatus());
    });
  }

  @override
  void dispose() {
    _poll?.cancel();
    _lifecycle?.dispose();
    super.dispose();
  }

  Future<void> _start() async {
    setState(() {
      _starting = true;
      _error = null;
      _modError = null;
      _statusFailures = 0;
      _recovering = false;
    });
    try {
      await _controller.start();
      if (!mounted || _closing) return;
      final current = _controller.snapshot;
      if (current.phase != LauncherPhase.ready || current.port == null) {
        if (mounted) setState(() => _error = current.message);
        return;
      }
      if (widget.directSession) {
        await _openSession();
      } else {
        _ensurePolling();
        await _readStatus();
      }
    } catch (error) {
      if (mounted) setState(() => _error = '$error');
    } finally {
      if (mounted) setState(() => _starting = false);
    }
  }

  Future<Map<String, Object?>> _fetchHostStatus(int port) async {
    final read = widget.readHostStatus;
    if (read != null) return read(port);
    final client = http.Client();
    try {
      return await DiagnosticsApi(
        base: 'http://127.0.0.1:$port',
        client: client,
      ).status().timeout(const Duration(seconds: 2));
    } finally {
      client.close();
    }
  }

  Future<void> _readStatus() async {
    if (!mounted || _closing || _reading || _app != null) return;
    _reading = true;
    try {
      if (_recovering) {
        await _controller.refresh();
        if (!mounted || _closing) return;
        setState(() {
          _recovering = _controller.snapshot.phase != LauncherPhase.ready;
          _error = _recovering ? _controller.snapshot.message : null;
        });
      }
      final current = _controller.snapshot;
      final port = current.port;
      if (current.phase != LauncherPhase.ready || port == null) return;

      final Map<String, Object?> host;
      try {
        host = await _fetchHostStatus(port);
        if (host['pid'] != current.pid) throw StateError('宿主进程已变化');
      } catch (_) {
        if (++_statusFailures >= 2) {
          _recovering = true;
          await _controller.refresh();
          if (mounted && !_closing) {
            setState(() {
              _hostStatus = const {};
              _packages = const [];
              _runtime = const {};
              _recovering = _controller.snapshot.phase != LauncherPhase.ready;
              _error = _recovering ? '宿主连接已断开。请重试启动。' : null;
            });
          }
        }
        return;
      }
      if (!mounted || _closing || _controller.snapshot != current) return;
      _statusFailures = 0;
      setState(() => _hostStatus = host);

      final installer = _controller.createFunctionPackageInstaller();
      if (installer == null) return;
      try {
        final results = await Future.wait<Object>([
          installer.listInstalled(),
          installer.runtimeStatus(),
        ], eagerError: true).timeout(const Duration(seconds: 2));
        if (!mounted || _closing || _controller.snapshot != current) return;
        setState(() {
          _packages = results[0] as List<InstalledFunctionPackage>;
          _runtime = results[1] as Map<String, ({bool ready, String? issue})>;
          _modError = null;
        });
      } catch (error) {
        if (mounted && _controller.snapshot == current) {
          setState(() => _modError = '读取功能包状态失败：$error');
        }
      } finally {
        installer.close();
      }
    } catch (error) {
      if (mounted && !_closing) setState(() => _error = '重新连接宿主失败：$error');
    } finally {
      _reading = false;
    }
  }

  Future<void> _managePackages(BuildContext context) async {
    final installer = _controller.createFunctionPackageInstaller();
    if (installer == null) return;
    await showFunctionPackagesDialog(context, installer);
    await _readStatus();
  }

  Future<void> _retryPet({String? model}) async {
    final installer = _controller.createFunctionPackageInstaller();
    if (_retryingPet || installer == null) {
      installer?.close();
      return;
    }
    setState(() => _retryingPet = true);
    try {
      await installer.retry('desk-pet', model: model);
      if (mounted) setState(() => _petError = null);
    } catch (error) {
      if (mounted) setState(() => _petError = '桌宠启动失败：$error');
    } finally {
      installer.close();
      if (mounted) setState(() => _retryingPet = false);
      await _readStatus();
    }
  }

  Future<void> _openSession([SettingsSection? initialSection]) async {
    final current = _controller.snapshot;
    final config = _hostStatus['config_path'];
    final configDirectory =
        (config is String ? parentDir(config) : null) ??
        chooseConfigDir(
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
    _poll?.cancel();
    setState(() {
      _app = Live2DShellApp(
        host: Uri.http('127.0.0.1:${current.port}'),
        configDirectory: configDirectory,
        archive: archive,
        sessions: sessions,
        initialSection: initialSection,
      );
    });
  }

  Future<void> _stopHost() async {
    _recovering = false;
    try {
      await _controller.stop();
      if (!mounted) return;
      setState(() {
        _hostStatus = const {};
        _packages = const [];
        _runtime = const {};
        _modError = null;
        final current = _controller.snapshot;
        _error = current.phase == LauncherPhase.idle ? null : current.message;
      });
    } catch (error) {
      if (mounted) setState(() => _error = '停止宿主失败：$error');
    }
  }

  Future<void> _showLogs() async {
    final path =
        _hostStatus['log_dir'] as String? ??
        chooseLogDir(
          exePath: _controller.snapshot.exePath ?? Platform.resolvedExecutable,
          env: Platform.environment,
        );
    if (path == null) {
      setState(() => _logError = '还没有日志目录。请重试启动后再打开。');
      return;
    }
    try {
      await (widget.openLogDirectory ?? _openLogsInExplorer)(path);
      if (mounted) setState(() => _logError = null);
    } catch (error) {
      if (mounted) setState(() => _logError = '打开日志目录失败：$error');
    }
  }

  Future<void> _openLogsInExplorer(String path) async {
    if (!await Directory(path).exists()) {
      throw StateError('目录还未创建。请重试启动后再打开。');
    }
    await Process.start('explorer.exe', [
      path.replaceAll('/', '\\'),
    ], mode: ProcessStartMode.detached);
  }

  @override
  Widget build(BuildContext context) =>
      _app ??
      MaterialApp(
        title: 'Live2D-Ai',
        debugShowCheckedModeBanner: false,
        theme: _startupTheme,
        home: Builder(
          builder: (BuildContext context) => LauncherHomeView(
            snapshot: _controller.snapshot,
            starting: _starting,
            recovering: _recovering,
            retryingPet: _retryingPet,
            hostStatus: _hostStatus,
            packages: _packages,
            runtime: _runtime,
            error: _error,
            modError: _modError,
            petError: _petError,
            logError: _logError,
            onStart: () => unawaited(_start()),
            onOpenSession: () => unawaited(_openSession()),
            onSelectModel: () =>
                unawaited(_openSession(SettingsSection.models)),
            onManagePackages: () => unawaited(_managePackages(context)),
            onRetryPet: () => unawaited(_retryPet()),
            onUseStageModelForPet: (String model) =>
                unawaited(_retryPet(model: model)),
            onStopHost: () => unawaited(_stopHost()),
            onShowLogs: () => unawaited(_showLogs()),
            onDismissPetError: () => setState(() => _petError = null),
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
