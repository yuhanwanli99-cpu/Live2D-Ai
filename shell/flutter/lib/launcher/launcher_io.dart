/// 桌面上的进程、就绪探测和记录文件。启动器入口专用。
library;

import 'dart:convert';
import 'dart:io';

import 'package:http/http.dart' as http;

import 'config_dir.dart';
import 'function_packages.dart';
import 'controller.dart';
import 'host_port.dart';
import 'instance_record.dart';
import 'port_listen.dart';

LauncherController buildDesktopController({int? requestedPort}) {
  final SiblingHostLocator locator = SiblingHostLocator();
  final String? exe = locator.findExeSync();
  final String? dir = chooseConfigDir(
    exePath: exe,
    env: Platform.environment,
    writable: directoryIsWritable,
  );
  final InstanceStore store = dir == null
      ? UnavailableInstanceStore()
      : FileInstanceStore(File(requestedPort != null && requestedPort != defaultHostPort
          ? '$dir/launcher-host-$requestedPort.json'
          : instanceFilePath(dir)));
  FunctionPackageInstaller? createInstaller(int port) {
    final String? directory = FunctionPackageInstaller.exeDir();
    return directory == null
        ? null
        : FunctionPackageInstaller(port: port, baseDir: directory);
  }

  late final LauncherController holder;
  final int? configuredPort = requestedPort ?? int.tryParse(
    Platform.environment['LIVE2D_AI_PORT'] ?? '',
  );
  holder = LauncherController(
    port:
        configuredPort != null && configuredPort > 0 && configuredPort <= 65535
        ? configuredPort
        : defaultHostPort,
    processes: DesktopHostProcess(),
    ready: HttpReadyProbe(),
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
  final ReadyProbe watch = probe ?? HttpReadyProbe();
  if (await watch.isReady(port)) {
    return null;
  }
  final String? exe = findExe != null
      ? findExe()
      : Platform.environment['LIVE2D_AI_HOST'] ??
            SiblingHostLocator().findExeSync();
  if (exe == null) {
    throw HttpException('找不到宿主程序 live2d-ai-desktop');
  }
  final StartedHost started = await (processes ?? DesktopHostProcess()).start(
    exePath: exe,
    port: port,
  );
  final DateTime deadline = DateTime.now().add(readyTimeout);
  while (DateTime.now().isBefore(deadline)) {
    if (await watch.isReady(port)) {
      return started.pid;
    }
    await Future<void>.delayed(pollGap);
  }
  throw HttpException('本入口拉起的宿主没有就绪');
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
  @override
  Future<String?> findExe() async => findExeSync();

  String? findExeSync() {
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
class DesktopHostProcess implements HostProcessPort {
  @override
  Future<bool> isAlive(int pid) async {
    if (pid <= 0) return false;
    try {
      final ProcessResult result = await Process.run('tasklist', <String>[
        '/FI',
        'PID eq $pid',
        '/FO',
        'CSV',
        '/NH',
      ]);
      return '${result.stdout}'.contains(',"$pid",');
    } catch (_) {
      return false;
    }
  }

  /// pid 还活着而且确实是这个 exe 才认。拿不到路径时不猜，直接 false。
  @override
  Future<bool> owns(int pid, String exePath) async {
    if (!await isAlive(pid)) return false;
    try {
      final ProcessResult result = await Process.run('powershell', <String>[
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        '(Get-Process -Id $pid -ErrorAction Stop).Path',
      ]);
      if (result.exitCode != 0) return false;
      final String actual = '${result.stdout}'.trim();
      return actual.isNotEmpty && sameProcessPath(actual, exePath);
    } catch (_) {
      return false;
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
    };
    final Process process = await Process.start(
      exePath,
      <String>['--web', '--http-port', '$port'],
      workingDirectory: work,
      environment: environment,
      mode: ProcessStartMode.detachedWithStdio,
    );
    await process.stdin.close();
    final StringBuffer buffer = StringBuffer();
    _collect(process.stdout, buffer);
    _collect(process.stderr, buffer);
    return StartedHost(
      pid: process.pid,
      exePath: exePath,
      output: buffer.toString,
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
      final ProcessResult result = await Process.run('netstat', <String>[
        '-ano',
        '-p',
        'tcp',
      ]);
      final ListenerHit? hit = listenerOnPort('${result.stdout}', port);
      if (hit == null) return '绑定 127.0.0.1:$port 失败';
      final ProcessResult tasks = await Process.run('tasklist', <String>[
        '/FI',
        'PID eq ${hit.pid}',
        '/FO',
        'CSV',
        '/NH',
      ]);
      return occupantMessage(
        port: port,
        hit: hit,
        imageName: imageNameFromTasklist('${tasks.stdout}', hit.pid),
      );
    } catch (_) {
      return '绑定 127.0.0.1:$port 失败';
    }
  }
}

void _collect(Stream<List<int>> stream, StringBuffer buffer) {
  stream.listen((List<int> bytes) {
    buffer.write(utf8.decode(bytes, allowMalformed: true));
  }, onError: (_) {});
}

bool directoryIsWritable(String dir) {
  try {
    final Directory directory = Directory(dir);
    if (!directory.existsSync()) {
      directory.createSync(recursive: true);
    }
    final File probe = File(_join(dir, '.live2d-ai-write-probe-$pid'));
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
