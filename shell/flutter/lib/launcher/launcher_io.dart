/// 桌面上的进程、就绪探测和记录文件。启动器入口专用。
library;

import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:http/http.dart' as http;

import 'config_dir.dart';
import 'function_packages.dart';
import 'controller.dart';
import 'host_port.dart';
import 'instance_record.dart';
import 'phase.dart';
import 'port_listen.dart';
import 'windows_process.dart';

LauncherController buildDesktopController({
  int? requestedPort,
  ReadyProbe? probe,
  HostProcessPort? processes,
  String? Function()? findExe,
  Duration readyTimeout = hostReadyTimeout,
  Duration pollGap = hostPollGap,
}) {
  final locator = SiblingHostLocator(findExe);
  final String? exe = locator.findExeSync();
  final int? configuredPort =
      requestedPort ?? int.tryParse(Platform.environment['LIVE2D_AI_PORT'] ?? '');
  final int port = configuredPort != null &&
          configuredPort > 0 && configuredPort <= 65535
      ? configuredPort
      : defaultHostPort;
  final bool injected = probe != null || processes != null;
  final String? dir = injected
      ? null
      : chooseConfigDir(
          exePath: exe,
          env: Platform.environment,
          writable: directoryIsWritable,
        );
  final File? instanceFile = dir == null
      ? null
      : File(port == defaultHostPort
          ? instanceFilePath(dir)
          : '$dir/launcher-host-$port.json');
  final InstanceStore store = injected
      ? MemoryInstanceStore()
      : instanceFile == null
          ? UnavailableInstanceStore()
          : FileInstanceStore(instanceFile);
  FunctionPackageInstaller? createInstaller(int port) {
    final String? directory = FunctionPackageInstaller.exeDir();
    return directory == null
        ? null
        : FunctionPackageInstaller(port: port, baseDir: directory);
  }

  late final LauncherController holder;
  holder = LauncherController(
    port: port,
    readyTimeout: readyTimeout,
    pause: () => Future<void>.delayed(pollGap),
    withStartupLock: instanceFile == null || exe == null
        ? null
        : (action) => _withStartupLock(instanceFile.parent, exe, port, action),
    findListeningHost: injected ? null : _findListeningHost,
    processes: processes ?? DesktopHostProcess(),
    ready: probe ?? HttpReadyProbe(),
    occupants: LoopbackOccupantLookup(),
    store: store,
    locator: locator,
    openSession: () {
      final int? port = holder.snapshot.port;
      return DesktopSessionOpener().open(port);
    },
    functionPackageInstaller: createInstaller,
    installPackages: () async {
      final FunctionPackageInstaller? installer = createInstaller(
        holder.snapshot.port ?? defaultHostPort,
      );
      if (installer == null) return '找不到启动器所在目录';
      try {
        return (await installer.installAll()).message;
      } finally {
        installer.close();
      }
    },
  );
  return holder;
}

/// 会话入口自己拉起同级宿主。已经在听就不再起第二份。
///
/// 探针、进程端口与宿主路径都可注入：单测用假实现，不真拉进程。
/// 轮询间隔与就绪时限沿用启动器状态机那对常量，避免成为界面动效时长。
Future<int?> ensureHostListening(
  int port, {
  ReadyProbe? probe,
  HostProcessPort? processes,
  String? Function()? findExe,
  Duration readyTimeout = hostReadyTimeout,
  Duration pollGap = hostPollGap,
}) async {
  if (probe != null && await probe.isReady(port)) return null;
  final controller = buildDesktopController(
    requestedPort: port,
    probe: probe,
    processes: processes,
    findExe: findExe ??
        (Platform.environment['LIVE2D_AI_HOST'] == null
            ? null
            : () => Platform.environment['LIVE2D_AI_HOST']),
    readyTimeout: readyTimeout,
    pollGap: pollGap,
  );
  await controller.start();
  if (controller.snapshot.phase != LauncherPhase.ready) {
    throw HttpException(controller.snapshot.message);
  }
  return controller.startedPid;
}

Future<int?> _findListeningHost(int port, String exe) async {
  if (!Platform.isWindows) return null;
  final hit = WindowsProcess.listener(port);
  if (hit == null) return null;
  final String? path = WindowsProcess.imagePath(hit.pid);
  return path != null && sameProcessPath(path, exe) ? hit.pid : null;
}

Future<void> _withStartupLock(
  Directory config,
  String exe,
  int port,
  Future<void> Function() action,
) async {
  final executable = await File(exe).resolveSymbolicLinks();
  final normalized = executable.replaceAll('\\', '/').toLowerCase();
  var key = 0x811c9dc5;
  for (final unit in normalized.codeUnits) {
    key = ((key ^ unit) * 0x01000193) & 0xffffffff;
  }
  final file = File('${config.path}/launcher-start-$key-$port.lock');
  final handle = await file.open(mode: FileMode.append);
  try {
    await handle.lock(FileLock.blockingExclusive, 0, 1);
    try {
      await action();
    } finally {
      await handle.unlock(0, 1);
    }
  } finally {
    await handle.close();
  }
}

/// 启动器打开的原生会话：同一份 exe，加上 `--session` 和宿主端口。
class DesktopSessionOpener {
  static List<String> arguments(int? port) {
    final List<String> args = <String>['--session'];
    if (port != null) {
      args.add('--port');
      args.add('$port');
    }
    return args;
  }

  Future<void> open(int? port) {
    final Map<String, String> env = Map<String, String>.from(
      Platform.environment,
    );
    env['LIVE2D_AI_SESSION'] = '1';
    if (port != null) {
      env['LIVE2D_AI_PORT'] = '$port';
    }
    return Process.start(
      Platform.resolvedExecutable,
      arguments(port),
      environment: env,
      mode: ProcessStartMode.detached,
    );
  }
}

/// 宿主 exe 与启动器放在同一目录。
class SiblingHostLocator implements HostLocator {
  SiblingHostLocator([this.findOverride]);

  final String? Function()? findOverride;

  @override
  Future<String?> findExe() async => findExeSync();

  String? findExeSync() {
    final find = findOverride;
    if (find != null) return find();
    final String? dir = parentDir(Platform.resolvedExecutable);
    if (dir == null) return null;
    final String name = Platform.isWindows
        ? 'live2d-ai-desktop.exe'
        : 'live2d-ai-desktop';
    final String candidate = _join(dir, name);
    if (File(candidate).existsSync()) return candidate;
    return null;
  }
}

class FileInstanceStore implements InstanceStore {
  FileInstanceStore(this.file);

  final File file;

  @override
  Future<void> clear() async {
    if (await file.exists()) {
      await file.delete();
    }
  }

  @override
  Future<InstanceRecord?> read() async {
    if (!await file.exists()) return null;
    try {
      final InstanceRecord? record = InstanceRecord.tryParse(
        await file.readAsString(),
      );
      if (record == null) await clear();
      return record;
    } catch (_) {
      return null;
    }
  }

  @override
  Future<void> write(InstanceRecord record) async {
    await file.parent.create(recursive: true);
    await file.writeAsString(record.encode(), flush: true);
  }
}

class HttpReadyProbe implements ReadyProbe {
  HttpReadyProbe({http.Client? client}) : _client = client ?? http.Client();

  final http.Client _client;

  @override
  Future<bool> isReady(int port) async {
    try {
      final http.Response response = await _client
          .get(Uri.parse('http://127.0.0.1:$port/api/v1/app/status'))
          .timeout(const Duration(seconds: 2));
      return response.statusCode == 200 && response.body.contains('"uptime_s"');
    } catch (_) {
      return false;
    }
  }
}

/// `detachedWithStdio`：Windows 上 Dart 用 DETACHED_PROCESS，不弹控制台，
/// 父进程退出后宿主还在，stderr 仍能读到绑定失败。
class DesktopHostProcess implements HostProcessPort, OwnedHostStop {
  @override
  Future<bool> requestStop(int port, int pid) async {
    final origin = 'http://127.0.0.1:$port';
    final client = http.Client();
    try {
      final response = await client.post(
        Uri.parse('$origin/api/v1/app/stop'),
        headers: {'Origin': origin, 'Content-Type': 'application/json'},
        body: jsonEncode({'pid': pid}),
      ).timeout(const Duration(seconds: 2));
      return response.statusCode == 200;
    } catch (_) {
      return false;
    } finally {
      client.close();
    }
  }
  @override
  Future<bool> isAlive(int pid) async =>
      Platform.isWindows && WindowsProcess.isAlive(pid);

  @override
  Future<bool> owns(int pid, String exePath) async {
    final String? actual = Platform.isWindows ? WindowsProcess.imagePath(pid) : null;
    return actual != null && sameProcessPath(actual, exePath);
  }

  @override
  Future<void> stopOwned(int pid, String exePath) async {
    if (!Platform.isWindows ||
        !WindowsProcess.stopOwned(pid, (actual) => sameProcessPath(actual, exePath))) {
      throw StateError('无法核对并结束宿主进程 $pid');
    }
  }

  @override
  Future<StartedHost> start({
    required String exePath,
    required int port,
  }) async {
    final String? work = parentDir(exePath);
    // 桌面产品没有浏览器播放器：宿主必须自己用 cpal 出声，口型 RMS 才来自
    // 同一路播放时钟（web 端由浏览器播放 + 浏览器 RMS，这条不适用）。
    final Map<String, String> environment = <String, String>{
      ...Platform.environment,
      'LIVE2D_AI_WEB_AUDIO': 'server',
      'LIVE2D_AI_LAUNCH_ID': '$pid-${DateTime.now().microsecondsSinceEpoch}',
    };
    final Process process = await Process.start(
      exePath,
      <String>['--web', '--http-port', '$port'],
      workingDirectory: work,
      environment: environment,
      mode: ProcessStartMode.detachedWithStdio,
    );
    await process.stdin.close();
    final _OutputTail buffer = _OutputTail();
    _collect(process.stdout, buffer);
    _collect(process.stderr, buffer);
    final handle = Platform.isWindows ? WindowsProcess.openForExitCode(process.pid) : 0;
    return StartedHost(
      pid: process.pid,
      exePath: exePath,
      output: () {
        final code = WindowsProcess.exitCode(handle);
        return code == null ? buffer.toString() : '$buffer\n退出码：$code';
      },
      release: () => WindowsProcess.close(handle),
    );
  }

  @override
  Future<void> stop(int pid) async {
    if (!Process.killPid(pid)) {
      if (!await isAlive(pid)) return;
      throw StateError('结束进程 $pid 失败');
    }
  }
}

class LoopbackOccupantLookup implements OccupantLookup {
  @override
  Future<String?> describe(int port) async {
    try {
      final Socket socket = await Socket.connect(
        InternetAddress.loopbackIPv4,
        port,
        timeout: const Duration(seconds: 1),
      );
      await socket.close();
    } on SocketException {
      return null;
    } catch (_) {
      return '绑定 127.0.0.1:$port 失败';
    }
    if (!Platform.isWindows) {
      return '绑定 127.0.0.1:$port 失败';
    }
    try {
      final hit = WindowsProcess.listener(port);
      if (hit == null) return '绑定 127.0.0.1:$port 失败';
      final path = WindowsProcess.imagePath(hit.pid);
      return occupantMessage(
        port: port,
        hit: hit,
        imageName: path?.split(RegExp(r'[\\/]')).last,
      );
    } catch (_) {
      return '绑定 127.0.0.1:$port 失败';
    }
  }
}

void _collect(Stream<List<int>> stream, _OutputTail buffer) {
  stream.listen(buffer.append, onError: (_) {});
}

class _OutputTail {
  static const int _capacity = 16 * 1024;
  final Uint8List _bytes = Uint8List(_capacity);
  int _length = 0;
  int _next = 0;

  void append(List<int> bytes) {
    final int count = bytes.length.clamp(0, _capacity);
    final int start = bytes.length - count;
    final int first = count.clamp(0, _capacity - _next);
    _bytes.setRange(_next, _next + first, bytes, start);
    _bytes.setRange(0, count - first, bytes, start + first);
    _next = (_next + count) % _capacity;
    _length = (_length + count).clamp(0, _capacity);
  }

  @override
  String toString() => utf8.decode([
    if (_length == _capacity) ..._bytes.getRange(_next, _capacity),
    ..._bytes.getRange(0, _next),
  ], allowMalformed: true);
}

int _probeSequence = 0;

bool directoryIsWritable(String dir) {
  try {
    final Directory directory = Directory(dir);
    if (!directory.existsSync()) {
      directory.createSync(recursive: true);
    }
    final File probe = File(_join(dir, '.live2d-ai-write-probe-$pid-${_probeSequence++}'));
    probe.writeAsStringSync('ok', flush: true);
    probe.deleteSync();
    return true;
  } catch (_) {
    return false;
  }
}

String _join(String dir, String name) {
  final String text = dir.replaceAll('\\', '/');
  if (text.endsWith('/')) return '$text$name';
  return '$text/$name';
}
