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
import 'launcher/launcher_io.dart';
import 'launcher/launcher_view.dart';
import 'launcher/local_mods_store.dart';
import 'live2d/live2d_host_desktop.dart'
    show waitForDesktopStageStarted, waitForDesktopStageStopped;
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
  final bool directSession = entryArgs.contains('--session');
  runApp(
    DesktopStartup(
      port: port,
      directSession: directSession,
      autoStart: directSession,
    ),
  );
}

class DesktopStartup extends StatefulWidget {
  const DesktopStartup({
    required this.port,
    this.directSession = false,
    this.autoStart = false,
    this.controller,
    this.localModsStore,
    this.readHostStatus,
    this.openLogDirectory,
    super.key,
  });

  final int? port;
  final bool directSession;
  final bool autoStart;
  final LauncherController? controller;
  final LocalModsStore? localModsStore;
  final Future<Map<String, Object?>> Function(int port)? readHostStatus;
  final Future<void> Function(String path)? openLogDirectory;

  @override
  State<DesktopStartup> createState() => _DesktopStartupState();
}

class _DesktopStartupState extends State<DesktopStartup> {
  late final LauncherController _controller =
      widget.controller ?? buildDesktopController(requestedPort: widget.port);
  bool _starting = false;
  bool _reading = false;
  bool _retryingPet = false;
  bool _switchingMode = false;
  LauncherLaunchMode _launchMode = LauncherLaunchMode.mainWindow;
  String? _error;
  String? _modError;
  String? _petError;
  String? _logError;
  int _statusFailures = 0;
  bool _recovering = false;
  bool _closing = false;
  Live2DShellApp? _app;
  RandomAccessFile? _mainStageLock;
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
    if (widget.autoStart) {
      unawaited(_start());
    } else {
      unawaited(_initPassive());
    }
  }

  LocalModsStore? _resolveLocalModsStore() {
    if (widget.localModsStore != null) return widget.localModsStore;
    if (widget.controller != null) return null;
    final exe = SiblingHostLocator().findExeSync();
    return exe == null ? null : LocalModsStore(exe);
  }

  Future<void> _loadOfflineMods() async {
    final LocalModsStore? store = _resolveLocalModsStore();
    if (store == null) return;
    try {
      final List<InstalledFunctionPackage> list = await store.listInstalled();
      if (mounted && _controller.snapshot.phase != LauncherPhase.ready) {
        setState(() {
          _packages = list;
          _runtime = const {};
        });
      }
    } catch (error) {
      if (mounted) setState(() => _modError = '读取本地功能包失败：$error');
    }
  }

  Future<void> _toggleOfflineMod(
    InstalledFunctionPackage package,
    bool enabled,
  ) async {
    final LocalModsStore? store = _resolveLocalModsStore();
    if (store == null) throw StateError('找不到本机宿主和 mods.json');
    await store.setEnabled(package.id, enabled);
    final list = await store.listInstalled();
    if (!list.any(
      (item) =>
          item.id == package.id && item.selectable && item.enabled == enabled,
    )) {
      throw StateError('${store.hostExe}：${package.id} 开关回读不一致');
    }
    if (mounted && _controller.snapshot.phase != LauncherPhase.ready) {
      setState(() {
        _packages = list;
        _modError = null;
      });
    }
  }

  Future<void> _initPassive() async {
    setState(() {
      _starting = false;
      _error = null;
      _modError = null;
    });
    try {
      await _controller.refresh();
      if (!mounted || _closing) return;
      final LauncherSnapshot current = _controller.snapshot;
      if (current.phase == LauncherPhase.ready && current.port != null) {
        _ensurePolling();
        await _readStatus();
      } else {
        await _loadOfflineMods();
      }
    } catch (error) {
      if (mounted) setState(() => _error = '$error');
    }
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
    unawaited(_releaseMainStage());
    super.dispose();
  }

  Future<void> _setLaunchMode(LauncherLaunchMode mode) async {
    if (_starting || _switchingMode || _closing) return;
    if (_controller.snapshot.phase == LauncherPhase.ready) {
      await _changeMode(mode);
    } else {
      setState(() => _launchMode = mode);
    }
  }

  Future<void> _start({bool openSessionWhenReady = false}) async {
    if (_starting || _switchingMode || _closing) return;
    final open = widget.directSession || openSessionWhenReady;
    final mode = open ? LauncherLaunchMode.mainWindow : _launchMode;
    setState(() {
      _starting = true;
      _error = null;
      _modError = null;
      _statusFailures = 0;
      _recovering = false;
    });
    try {
      final store = _resolveLocalModsStore();
      if (store != null && mode == LauncherLaunchMode.mainWindow) {
        await _controller.refresh();
        if (_closing || !mounted) return;
        if (_controller.snapshot.phase == LauncherPhase.idle) {
          final packages = await store.listInstalled();
          if (packages.any(
            (item) => item.id == 'desk-pet' && item.enabled && item.selectable,
          )) {
            await store.setEnabled('desk-pet', false);
          }
        }
      }
      await _controller.start();
      if (!mounted || _closing) return;
      final current = _controller.snapshot;
      if (current.phase != LauncherPhase.ready || current.port == null) {
        if (mounted) setState(() => _error = current.message);
        return;
      }
      if (open || mode == LauncherLaunchMode.deskPetOnly) {
        await _changeMode(mode, openSession: open);
      }
      if (_app == null) {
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
    if (!mounted || _closing || _reading || _switchingMode || _app != null)
      return;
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
          if (!_starting && !_switchingMode) {
            _launchMode = _runtime['desk-pet']?.ready == true
                ? LauncherLaunchMode.deskPetOnly
                : LauncherLaunchMode.mainWindow;
          }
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

  Future<void> _retryPet({String? model}) =>
      _changeMode(LauncherLaunchMode.deskPetOnly, model: model);

  Future<void> _openSession([SettingsSection? initialSection]) => _changeMode(
    LauncherLaunchMode.mainWindow,
    openSession: true,
    initialSection: initialSection,
  );

  Future<void> _changeMode(
    LauncherLaunchMode mode, {
    bool openSession = false,
    SettingsSection? initialSection,
    String? model,
  }) async {
    if (_switchingMode || _closing || !mounted) return;
    final current = _controller.snapshot;
    if (current.phase != LauncherPhase.ready || current.port == null) return;
    final petMode = mode == LauncherLaunchMode.deskPetOnly;
    final previousApp = _app;
    var previousPetReady = false;
    final installer = _controller.createFunctionPackageInstaller();
    setState(() {
      _switchingMode = true;
      _retryingPet = petMode;
      _petError = null;
      _error = null;
    });
    try {
      if (petMode) {
        if (installer == null) throw StateError('桌宠管理当前不可用');
        if (previousApp != null) {
          setState(() => _app = null);
          await WidgetsBinding.instance.endOfFrame;
          await waitForDesktopStageStopped().timeout(
            const Duration(seconds: 4),
          );
          await _releaseMainStage();
        }
        if (_closing || !mounted) return;
        await installer.waitForStageStopped();
        if (_closing || !mounted) return;
        final packages = await installer.listInstalled();
        if (!packages.any((pkg) => pkg.id == 'desk-pet' && pkg.selectable)) {
          throw StateError('桌宠未安装或不可用，请在功能包页检查');
        }
        if (model != null ||
            (await installer.runtimeStatus())['desk-pet']?.ready != true) {
          await installer.retry('desk-pet', model: model);
        }
        final focused = await installer.revealDeskPet();
        if (mounted && !focused) {
          setState(() => _petError = '桌宠已显示，Windows 未将它切到前台');
        }
      } else {
        if (widget.controller == null && installer != null) {
          previousPetReady =
              (await installer.runtimeStatus())['desk-pet']?.ready == true;
        }
        await _prepareMainStage(installer);
        if (openSession && mounted && !_closing) {
          await _mountSession(initialSection);
          if (previousPetReady) await waitForDesktopStageStarted();
        }
      }
      if (mounted && !_closing) setState(() => _launchMode = mode);
    } catch (error) {
      String? recoveryIssue;
      if (previousPetReady && installer != null && mounted && !_closing) {
        try {
          if (_app != null) {
            setState(() => _app = null);
            await WidgetsBinding.instance.endOfFrame;
            await waitForDesktopStageStopped().timeout(
              const Duration(seconds: 4),
            );
          }
          await _releaseMainStage();
          await installer.waitForStageStopped();
          if ((await installer.runtimeStatus())['desk-pet']?.ready != true) {
            await installer.retry('desk-pet');
          }
          await installer.revealDeskPet();
          if (mounted && !_closing) {
            setState(() => _launchMode = LauncherLaunchMode.deskPetOnly);
          }
        } catch (recoveryError) {
          recoveryIssue = '，恢复桌宠失败：$recoveryError';
        }
      }
      if (previousApp != null && _app == null && mounted && !_closing) {
        try {
          await _prepareMainStage(installer);
          if (mounted && !_closing) setState(() => _app = previousApp);
        } catch (_) {
          // 无法确认桌宠已停止，保留启动器作为恢复入口。
        }
      }
      if (mounted && !_closing) {
        final message = petMode
            ? '桌宠切换失败：$error'
            : '主窗口切换失败：$error${recoveryIssue ?? ''}';
        setState(() {
          if (petMode) {
            _petError = message;
          } else {
            _error = message;
          }
        });
        if (_app != null) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            _sessionMessenger.currentState?.showSnackBar(
              SnackBar(content: Text(message)),
            );
          });
        }
      }
    } finally {
      if (_app == null) await _releaseMainStage();
      installer?.close();
      if (mounted && !_closing) {
        setState(() {
          _switchingMode = false;
          _retryingPet = false;
        });
        if (_app == null) {
          _ensurePolling();
          await _readStatus();
        }
      }
    }
  }

  Future<void> _prepareMainStage(FunctionPackageInstaller? installer) async {
    if (widget.controller == null && _mainStageLock == null) {
      final status = await _fetchHostStatus(_controller.snapshot.port!);
      final config = status['config_path'];
      final dir = config is String && File(config).isAbsolute
          ? File(config).parent.path
          : null;
      if (dir == null) throw StateError('宿主未返回主舞台配置目录');
      final file = File('$dir${Platform.pathSeparator}main-stage.lock');
      final handle = await file.open(mode: FileMode.append);
      try {
        await handle.lock(FileLock.exclusive, 0, 1);
      } catch (_) {
        await handle.close();
        throw StateError('${file.path}：另一窗口正在使用舞台或正在打开桌宠');
      }
      _mainStageLock = handle;
    }
    if (installer == null) return;
    for (final pkg in await installer.listInstalled()) {
      if (pkg.id == 'desk-pet' && pkg.enabled) {
        await installer.setEnabled(pkg, false);
        break;
      }
    }
    await installer.waitForDeskPetStopped();
  }

  Future<void> _releaseMainStage() async {
    final handle = _mainStageLock;
    _mainStageLock = null;
    await handle?.close();
  }

  final _sessionMessenger = GlobalKey<ScaffoldMessengerState>();

  Future<void> _mountSession(SettingsSection? initialSection) async {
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
    if (!mounted || _closing) return;
    _poll?.cancel();
    _poll = null;
    setState(() {
      _app = Live2DShellApp(
        host: Uri.http('127.0.0.1:${current.port}'),
        configDirectory: configDirectory,
        archive: archive,
        sessions: sessions,
        initialSection: initialSection,
        messengerKey: _sessionMessenger,
        onSwitchToDeskPet: _retryPet,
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
        _runtime = const {};
        _modError = null;
        final current = _controller.snapshot;
        _error = current.phase == LauncherPhase.idle ? null : current.message;
      });
      await _loadOfflineMods();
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
            launchMode: _launchMode,
            hostStatus: _hostStatus,
            packages: _packages,
            runtime: _runtime,
            error: _error,
            modError: _modError,
            petError: _petError,
            logError: _logError,
            onLaunchModeChanged: (LauncherLaunchMode mode) =>
                unawaited(_setLaunchMode(mode)),
            onStart: () => unawaited(_start()),
            onStartAndOpenSession: () =>
                unawaited(_start(openSessionWhenReady: true)),
            onToggleOfflinePackage: _toggleOfflineMod,
            onOpenSession: () => unawaited(_openSession()),
            onSelectModel: () =>
                unawaited(_openSession(SettingsSection.models)),
            onRefreshStatus: _readStatus,
            createInstaller: _controller.createFunctionPackageInstaller,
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
