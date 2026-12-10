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
import 'api/diagnostics_api.dart';
import 'design/tokens.dart';
import 'settings/settings_sections.dart';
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
  runApp(DesktopStartup(port: port, directSession: entryArgs.contains('--session')));
}

class DesktopStartup extends StatefulWidget {
  const DesktopStartup({required this.port, this.directSession = false, super.key});

  final int? port;
  final bool directSession;

  @override
  State<DesktopStartup> createState() => _DesktopStartupState();
}

class _DesktopStartupState extends State<DesktopStartup> {
  late final LauncherController _controller =
      buildDesktopController(requestedPort: widget.port);
  bool _starting = true;
  bool _reading = false;
  bool _retryingPet = false;
  String? _error;
  String? _modError;
  Live2DShellApp? _app;
  Timer? _poll;
  AppLifecycleListener? _lifecycle;
  Map<String, Object?> _hostStatus = const {};
  List<InstalledFunctionPackage> _packages = const [];
  Map<String, ({bool ready, String? issue})> _runtime = const {};

  @override
  void initState() {
    super.initState();
    if (!widget.directSession) {
      _lifecycle = AppLifecycleListener(onExitRequested: () async {
        if (_controller.startedPid != null) await _controller.stop();
        return AppExitResponse.exit;
      });
    }
    unawaited(_start());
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
    });
    try {
      await _controller.start();
      final current = _controller.snapshot;
      if (current.phase != LauncherPhase.ready || current.port == null) {
        if (mounted) setState(() => _error = current.message);
        return;
      }
      if (widget.directSession) {
        await _openSession();
      } else {
        await _readStatus();
        _poll ??= Timer.periodic(const Duration(seconds: 1), (_) {
          unawaited(_readStatus());
        });
      }
    } catch (error) {
      if (mounted) setState(() => _error = '$error');
    } finally {
      if (mounted) setState(() => _starting = false);
    }
  }

  Future<void> _readStatus() async {
    if (!mounted || _reading || _app != null) return;
    final installer = _controller.createFunctionPackageInstaller();
    final port = _controller.snapshot.port;
    if (installer == null || port == null) return;
    _reading = true;
    final client = http.Client();
    final diagnostics = DiagnosticsApi(base: 'http://127.0.0.1:$port', client: client);
    try {
      final results = await Future.wait([
        diagnostics.status(),
        installer.listInstalled(),
        installer.runtimeStatus(),
      ]);
      if (!mounted) return;
      setState(() {
        _hostStatus = results[0] as Map<String, Object?>;
        _packages = results[1] as List<InstalledFunctionPackage>;
        _runtime = results[2] as Map<String, ({bool ready, String? issue})>;
        _modError = null;
      });
    } catch (error) {
      if (mounted) setState(() => _modError = '读取功能包状态失败：$error');
    } finally {
      client.close();
      installer.close();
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
    } catch (error) {
      if (mounted) setState(() => _modError = '桌宠启动失败：$error');
    } finally {
      installer.close();
      if (mounted) setState(() => _retryingPet = false);
      await _readStatus();
    }
  }

  Future<void> _openSession([SettingsSection? initialSection]) async {
    final current = _controller.snapshot;
    final config = _hostStatus['config_path'];
    final configDirectory = (config is String ? parentDir(config) : null) ??
        chooseConfigDir(
          exePath: current.exePath,
          env: Platform.environment,
          writable: directoryIsWritable,
        );
    if (configDirectory == null) throw StateError('找不到本机配置目录');
    final archive = SessionHistoryFile.desktop() ??
        SessionHistoryFile(File('$configDirectory/home/native-chat-history.json'));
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

  Future<void> _showLogs() async {
    final current = _controller.snapshot;
    final base = parentDir(current.exePath ?? Platform.resolvedExecutable);
    final local = Platform.environment['LOCALAPPDATA'];
    final candidates = [
      if (base != null) '$base/logs',
      if (local != null) '$local/live2d-ai/logs',
    ];
    for (final path in candidates) {
      if (await Directory(path).exists()) {
        await Process.start('explorer.exe', [path], mode: ProcessStartMode.detached);
        return;
      }
    }
    if (mounted) setState(() => _modError = '还没有日志目录。请重试启动后再打开。');
  }

  @override
  Widget build(BuildContext context) => _app ?? MaterialApp(
    title: 'Live2D Ai',
    debugShowCheckedModeBanner: false,
    theme: _startupTheme,
    home: Builder(builder: (context) {
      final current = _controller.snapshot;
      final ready = current.phase == LauncherPhase.ready;
      final enabled = _packages.where((package) => package.enabled);
      final count = enabled.where((package) => _runtime[package.id]?.ready == true).length;
      final pet = _packages.where((package) => package.id == 'desk-pet').firstOrNull;
      final model = _hostStatus['active_model_url'] as String? ?? '';
      final modelSegments = Uri.tryParse(model)?.pathSegments;
      return Scaffold(
        appBar: AppBar(title: const Text('Live2D Ai')),
        body: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 660),
            child: ListView(shrinkWrap: true, padding: const EdgeInsets.all(Space.s6), children: [
              if (_starting) const LinearProgressIndicator(),
              ListTile(
                leading: Icon(ready ? Icons.check_circle_outline : Icons.computer),
                title: Text(_starting ? '正在连接本地宿主…' : '宿主${current.phaseLabel}'),
                subtitle: Text(current.port == null ? current.message : '127.0.0.1:${current.port}'),
              ),
              if (_error case final error?) Card(
                child: Padding(
                  padding: const EdgeInsets.all(Space.s4),
                  child: SelectableText(error),
                ),
              ),
              if (ready) ...[
                ListTile(
                  leading: const Icon(Icons.face_retouching_natural),
                  title: const Text('舞台模型'),
                  subtitle: Text(
                    (_hostStatus['active_model_url'] as String? ?? '').isEmpty
                      ? '尚未加载模型' : '${_hostStatus['active_model_id']}',
                  ),
                  trailing: TextButton(
                    onPressed: () => _openSession(SettingsSection.models),
                    child: const Text('选择模型'),
                  ),
                ),
                ListTile(title: Text('功能包 $count / ${enabled.length} 已就绪')),
                for (final package in _packages) ListTile(
                  dense: true,
                  title: Text(package.name),
                  subtitle: Text(_runtime[package.id]?.issue ?? package.reason ??
                    (!package.enabled ? '已停用' :
                      _runtime[package.id]?.ready == true ? '已就绪' : '正在等待功能就绪')),
                ),
              ],
              if (_modError case final error?) SelectableText(error),
              const SizedBox(height: 16),
              Wrap(spacing: 8, runSpacing: 8, children: [
                if (ready) ...[
                  FilledButton(onPressed: _openSession, child: const Text('开始对话')),
                  OutlinedButton(
                    onPressed: () => _managePackages(context),
                    child: const Text('管理功能包'),
                  ),
                  if (pet != null && _runtime['desk-pet']?.ready != true)
                    OutlinedButton(
                      onPressed: _retryingPet ? null : _retryPet,
                      child: Text(!pet.enabled ? '打开桌宠' : '重试桌宠'),
                    ),
                  if (pet != null && _runtime['desk-pet']?.issue != null &&
                      modelSegments != null && modelSegments.length > 1 &&
                      modelSegments.first == 'models')
                    OutlinedButton(
                      onPressed: _retryingPet ? null : () => _retryPet(
                        model: modelSegments.skip(1).join('/'),
                      ),
                      child: const Text('桌宠使用舞台模型'),
                    ),
                  TextButton(
                    onPressed: () async {
                      await _controller.stop();
                      if (mounted) setState(() {
                        _packages = const [];
                        _runtime = const {};
                        _error = _controller.snapshot.phase == LauncherPhase.failed
                            ? _controller.snapshot.message : null;
                      });
                    },
                    child: const Text('停止宿主'),
                  ),
                ],
                if (!_starting && !ready)
                  FilledButton(onPressed: _start, child: const Text('重试')),
                TextButton(onPressed: _showLogs, child: const Text('打开日志目录')),
              ]),
            ]),
          ),
        ),
      );
    }),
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
