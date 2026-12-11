/// 发布包里的功能包安装（M5 验收修复：启动器必须有安装入口）。
///
/// 启动器同级 mods-packages/ 下的每个子目录是一份 schema 1/2 进程 Mod
/// 发行物（mod.toml + 入口 exe）。宿主就绪时把它装进宿主 mods/ 并启用；
/// 没有功能包时返回明确提示，不静默。
///
/// 0.8.0-rc.2 验收缺陷（rc.3 M5）：批量安装时每个包都只发「初始 enabled + 本包」，
/// 下一个包的 POST 就把上一个包从勾选里挤掉；宿主 200 响应里的 failed 也没解析，
/// 于是界面显示三个包全部启用而实际只有最后一个在跑。现在的协议：
///
/// 1. 安装前 GET /api/v1/mods/discovered 取原始 enabled 与每包是否已装/可选；
/// 2. 逐包累积 enabled——每次都把此前成功的 id 带上，宿主才不会停掉它们；
/// 3. 解析 200 里的 failed（进程启动失败）与 started，逐包记结果，失败继续；
/// 4. 全部结束后再 GET 一次，用宿主最终 enabled 校正显示。
library;

import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:http/http.dart' as http;

/// 发布包里的功能包目录名（与启动器 exe 同级）。
const String functionPackagesFolder = 'mods-packages';

/// 单个功能包的处理结果状态。
enum FunctionPackageState {
  /// 本次安装（或已安装后本次启用）成功。
  installed,

  /// 安装前就已启用，本次保留不动。进程就绪由宿主管理。
  alreadyRunning,

  /// 已写进勾选，但宿主进程启动失败（200 响应 failed 里带原因）。
  startFailed,

  /// 宿主标记不可选（例如依赖不满足），本次没有尝试安装。
  unavailable,

  /// 安装 / 启用请求失败（400、409、网络错误等）。
  failed,
}

/// 一个功能包的逐包结果，供界面逐行展示。
class FunctionPackageStatus {
  const FunctionPackageStatus({
    required this.id,
    required this.state,
    this.detail,
  });

  final String id;
  final FunctionPackageState state;

  /// 失败原因或补充说明；成功时可为空。
  final String? detail;
}

class FunctionPackageInstallResult {
  const FunctionPackageInstallResult({
    required this.installed,
    required this.message,
    this.statuses = const <FunctionPackageStatus>[],
  });

  /// 本次安装并启用的 id（不含原已启用与失败项）。
  final List<String> installed;

  /// 多行文本，每行一个功能包的结果。
  final String message;

  /// 逐包结果（含原已启用项与失败原因）。
  final List<FunctionPackageStatus> statuses;
}

/// mods-packages/ 下的一个候选目录与清单 id。
class _PackageDir {
  const _PackageDir({required this.dir, this.id});

  final String dir;
  final String? id;
}

/// 从宿主读取的功能包清单项。enabled 表示配置状态。
class InstalledFunctionPackage {
  const InstalledFunctionPackage({
    required this.id,
    required this.name,
    required this.version,
    required this.enabled,
    required this.selectable,
    this.canUninstall = false,
    this.reason,
  });

  final String id;
  final String name;
  final String version;
  final bool enabled;
  final bool selectable;
  final bool canUninstall;
  final String? reason;

  static InstalledFunctionPackage? tryParse(Object? json) {
    if (json is! Map) return null;
    final Object? id = json['id'];
    if (id is! String) return null;
    return InstalledFunctionPackage(
      id: id,
      name: json['name'] is String ? json['name'] as String : id,
      version: json['version'] is String ? json['version'] as String : '',
      enabled: json['enabled'] == true,
      // 真宿主一定带 selectable；缺字段时按可选处理，避免把正常包误判成不可选。
      selectable: json['selectable'] != false,
      canUninstall: json['can_uninstall'] == true,
      reason: json['reason'] is String ? json['reason'] as String : null,
    );
  }
}

/// POST /api/v1/mods/discovered 的 200 响应里批量安装关心的两个字段。
class _SelectReport {
  const _SelectReport({required this.started, required this.failed});

  final List<String> started;
  final Map<String, String> failed;

  static _SelectReport parse(String body) {
    final List<String> started = <String>[];
    final Map<String, String> failed = <String, String>{};
    Object? decoded;
    try {
      decoded = jsonDecode(body);
    } on FormatException {
      return const _SelectReport(
        started: <String>[],
        failed: <String, String>{},
      );
    }
    if (decoded is Map) {
      final Object? startedJson = decoded['started'];
      if (startedJson is List) {
        for (final Object? item in startedJson) {
          if (item is String) started.add(item);
        }
      }
      final Object? failedJson = decoded['failed'];
      if (failedJson is List) {
        for (final Object? item in failedJson) {
          if (item is! Map) continue;
          final Object? id = item['id'];
          if (id is! String) continue;
          final Object? reason = item['reason'];
          failed[id] = reason is String ? reason : '宿主未给原因';
        }
      }
    }
    return _SelectReport(started: started, failed: failed);
  }
}

/// 宿主非 200。code 用来识别 400 install_failed（安装竞态时退回只启用）。
class _ApiError implements Exception {
  const _ApiError({required this.statusCode, this.code, required this.message});

  final int statusCode;
  final String? code;
  final String message;

  String get display {
    final String suffix = code == null ? '' : ' $code';
    return 'HTTP $statusCode$suffix：$message';
  }

  @override
  String toString() => display;
}

class FunctionPackageInstaller {
  FunctionPackageInstaller({
    required this.port,
    required this.baseDir,
    http.Client? client,
  }) : client = client ?? http.Client();

  final int port;
  final String baseDir;
  final http.Client client;

  static const Duration _discoveryTimeout = Duration(seconds: 8);
  static const Duration _selectionTimeout = Duration(seconds: 45);

  /// 启动器 exe 所在目录（功能包目录与它同级）。
  static String? exeDir() {
    final String exe = Platform.resolvedExecutable;
    final int index = exe.lastIndexOf(Platform.pathSeparator);
    return index > 0 ? exe.substring(0, index) : null;
  }

  /// mods-packages/ 下每个含 mod.toml 的子目录。
  List<String> candidateDirs() {
    final String sep = Platform.pathSeparator;
    final Directory root = Directory('$baseDir$sep$functionPackagesFolder');
    if (!root.existsSync()) {
      return const <String>[];
    }
    final List<String> dirs = <String>[];
    for (final FileSystemEntity entity in root.listSync()) {
      if (entity is! Directory) continue;
      if (!File('${entity.path}${sep}mod.toml').existsSync()) continue;
      dirs.add(entity.path);
    }
    // 批量安装按目录名排序：处理顺序确定，逐包累积与界面结果可复现。
    dirs.sort();
    return dirs;
  }

  /// 从清单读 id（安装目录名 = id；发布物目录可带版本号）。
  String? manifestId(String dir) {
    final String sep = Platform.pathSeparator;
    final File manifest = File('$dir${sep}mod.toml');
    if (!manifest.existsSync()) return null;
    // id 位于 TOML 根表，可以使用基本或字面字符串。
    final String header = manifest
        .readAsStringSync()
        .split(RegExp(r'^[ \t]*\[', multiLine: true))
        .first;
    final RegExpMatch? match = RegExp(
      r'''^[ \t]*id[ \t]*=[ \t]*(["'])([a-z0-9-]+)\1[ \t]*(?:#.*)?\r?$''',
      multiLine: true,
    ).firstMatch(header);
    return match?.group(2);
  }

  /// 调用失败由界面显示，避免将连接错误误报为空列表。
  Future<List<InstalledFunctionPackage>> listInstalled() => _discover();

  Future<List<Map>> _runtimeRows() async {
    final response = await client
        .get(Uri.http('127.0.0.1:$port', '/api/v1/mods/runtime'))
        .timeout(const Duration(seconds: 3));
    if (response.statusCode != 200) throw _apiErrorFrom(response);
    final data = jsonDecode(utf8.decode(response.bodyBytes));
    return (data['mods'] as List).whereType<Map>().toList();
  }

  Future<Map<String, ({bool ready, String? issue})>> runtimeStatus() async {
    final rows = await _runtimeRows();
    return {
      for (final row in rows)
        if (row['id'] is String)
          row['id'] as String: (
            ready:
                row['function_ready'] == true &&
                row['handshake'] == 'ready' &&
                row['closed'] != true,
            issue: row['last_error'] as String?,
          ),
    };
  }

  Future<void> waitForDeskPetStopped() async {
    final elapsed = Stopwatch()..start();
    do {
      if (!(await _runtimeRows()).any(
        (row) =>
            row['id'] == 'desk-pet' &&
            row['pid'] is int &&
            (row['pid'] as int) > 0 &&
            row['closed'] != true,
      ))
        return;
      await Future<void>.delayed(const Duration(microseconds: 100000));
    } while (elapsed.elapsed < const Duration(seconds: 5));
    throw StateError('桌宠仍在运行，请停止桌宠后再打开主窗口');
  }

  Future<void> waitForStageStopped() async {
    final elapsed = Stopwatch()..start();
    do {
      final reply = await client
          .get(Uri.http('127.0.0.1:$port', '/api/v1/render/state'))
          .timeout(const Duration(seconds: 2));
      if (reply.statusCode != 200) throw _apiErrorFrom(reply);
      final state = jsonDecode(utf8.decode(reply.bodyBytes));
      if (state is Map && state['subscribers'] == 0) return;
      await Future<void>.delayed(const Duration(microseconds: 100000));
    } while (elapsed.elapsed < const Duration(seconds: 4));
    throw StateError('主舞台仍有画面连接，请关闭其他主窗口后重试');
  }

  /// 窗口显示与 Windows 授权聚焦分别回报。
  Future<bool> revealDeskPet() async {
    final elapsed = Stopwatch()..start();
    do {
      for (final row in await _runtimeRows()) {
        if (row['id'] != 'desk-pet' || row['closed'] == true) continue;
        if (row['last_error'] case final String error when error.isNotEmpty) {
          throw StateError(error);
        }
        if (row['function_ready'] != true || row['handshake'] != 'ready')
          continue;
        final reply = await const MethodChannel('live2d_ai/window')
            .invokeMapMethod<String, bool>('revealDeskPet', row['pid']);
        if (reply?['visible'] == true) return reply?['focused'] == true;
      }
      await Future<void>.delayed(const Duration(microseconds: 100000));
    } while (elapsed.elapsed < const Duration(seconds: 5));
    throw StateError('桌宠角色窗尚未显示，请检查模型或重试');
  }

  Future<void> retry(String id, {String? model}) async {
    if (model != null) {
      final origin = 'http://127.0.0.1:$port';
      final response = await client
          .post(
            Uri.parse('$origin/api/v1/mods/${Uri.encodeComponent(id)}/config'),
            headers: {'Origin': origin, 'Content-Type': 'application/json'},
            body: jsonEncode({
              'config': {'skin': model},
            }),
          )
          .timeout(_selectionTimeout);
      if (response.statusCode != 200) throw _apiErrorFrom(response);
      final result = jsonDecode(utf8.decode(response.bodyBytes));
      if (result['enabled'] == true) {
        if (_SelectReport.parse(response.body).failed[id] case final reason?) {
          throw _ApiError(statusCode: 200, message: reason);
        }
        return;
      }
    }
    final report = await _select(retry: id);
    if (report.failed[id] case final reason?) {
      throw _ApiError(statusCode: 200, message: reason);
    }
  }

  Future<void> uninstall(InstalledFunctionPackage package) async {
    await _select(uninstall: package.id);
    final List<InstalledFunctionPackage> packages = await _discover();
    if (packages.any((row) => row.id == package.id && row.canUninstall)) {
      throw const _ApiError(statusCode: 200, message: '宿主未确认卸载');
    }
  }

  /// 从用户明确选中的解压目录安装。只提交这一份功能包。
  Future<FunctionPackageInstallResult> installDirectory(
    String directory, {
    bool enable = true,
  }) async {
    final String? id = Directory(directory).isAbsolute
        ? manifestId(directory)
        : null;
    if (id == null) {
      return _failedBeforeStart('请选择包含有效 mod.toml 的功能包目录');
    }
    if (!enable) {
      final List<InstalledFunctionPackage> before = await _discover();
      if (before.any((InstalledFunctionPackage pkg) => pkg.id == id)) {
        return _failedBeforeStart('功能包 $id 已安装');
      }
      await _select(
        enabled: <String>[
          for (final InstalledFunctionPackage pkg in before)
            if (pkg.enabled) pkg.id,
        ],
        install: directory,
      );
      final bool installed = (await _discover()).any(
        (InstalledFunctionPackage pkg) => pkg.id == id && !pkg.enabled,
      );
      return installed
          ? FunctionPackageInstallResult(
              installed: <String>[id],
              message: '已安装 $id。可先在设置中填写配置，再启用。',
            )
          : _failedBeforeStart('宿主未确认安装');
    }
    return _installDirectories(<String>[directory]);
  }

  Future<void> setEnabled(
    InstalledFunctionPackage package,
    bool enabled,
  ) async {
    final List<InstalledFunctionPackage> before = await _discover();
    final bool available = before.any(
      (InstalledFunctionPackage row) =>
          row.id == package.id && (!enabled || row.selectable),
    );
    if (!available) {
      throw const _ApiError(statusCode: 200, message: '功能包已不可用，请刷新');
    }
    final List<String> unchanged = <String>[
      for (final InstalledFunctionPackage row in before)
        if (row.enabled && row.id != package.id) row.id,
    ];
    final _SelectReport report = await _select(
      enabled: <String>[...unchanged, if (enabled) package.id],
    );
    final String? failure = report.failed[package.id];
    if (enabled && failure != null) {
      try {
        await _select(enabled: unchanged);
      } catch (error) {
        throw _ApiError(statusCode: 200, message: '$failure；恢复功能包状态失败：$error');
      }
      throw _ApiError(statusCode: 200, message: failure);
    }
    final bool confirmed = (await _discover()).any(
      (InstalledFunctionPackage row) =>
          row.id == package.id && row.enabled == enabled,
    );
    if (!confirmed) {
      throw const _ApiError(statusCode: 200, message: '宿主未确认更改');
    }
  }

  /// 安装并启用全部功能包；已有启用项保持不变。
  ///
  /// 关键点（rc.3 M5）：安装前发现一次拿原始 enabled；逐包累积并在每次 POST
  /// 带上此前成功的 id；200 里的 failed 逐包如实记；失败不中断后续包；
  /// 全部结束后再发现一次，用宿主最终状态校正。
  Future<FunctionPackageInstallResult> installAll() async =>
      _installDirectories(candidateDirs());

  Future<FunctionPackageInstallResult> _installDirectories(
    List<String> directories,
  ) async {
    final List<_PackageDir> packages = <_PackageDir>[
      for (final String dir in directories)
        _PackageDir(dir: dir, id: manifestId(dir)),
    ];
    if (packages.isEmpty) {
      return const FunctionPackageInstallResult(
        installed: <String>[],
        message: '安装目录未附带功能包。可以选择已解压的功能包目录。',
      );
    }
    final List<InstalledFunctionPackage> before;
    try {
      before = await _discover();
    } on _ApiError catch (error) {
      return _failedBeforeStart('读取宿主功能包列表失败（${error.display}）');
    } catch (error) {
      return _failedBeforeStart('读取宿主功能包列表失败（$error）');
    }
    final Map<String, InstalledFunctionPackage> byId =
        <String, InstalledFunctionPackage>{
          for (final InstalledFunctionPackage row in before) row.id: row,
        };
    final List<String> accumulated = <String>[
      for (final InstalledFunctionPackage row in before)
        if (row.enabled) row.id,
    ];
    final Set<String> packageIds = <String>{
      for (final _PackageDir package in packages)
        if (package.id != null) package.id!,
    };
    final List<FunctionPackageStatus> statuses = <FunctionPackageStatus>[];
    // 本次未处理的已启用功能包原样保留。
    for (final InstalledFunctionPackage row in before) {
      if (!row.enabled || packageIds.contains(row.id)) continue;
      statuses.add(
        FunctionPackageStatus(
          id: row.id,
          state: FunctionPackageState.alreadyRunning,
          detail: '安装前已启用，本次保持不变',
        ),
      );
    }
    final List<String> installed = <String>[];
    final Set<String> handled = <String>{};
    for (final _PackageDir package in packages) {
      final String? id = package.id;
      if (id == null) {
        statuses.add(
          FunctionPackageStatus(
            id: _leaf(package.dir),
            state: FunctionPackageState.failed,
            detail: '清单缺少 id',
          ),
        );
        continue;
      }
      if (!handled.add(id)) {
        statuses.add(
          FunctionPackageStatus(
            id: id,
            state: FunctionPackageState.alreadyRunning,
            detail: '同一 id 的重复目录，已跳过',
          ),
        );
        continue;
      }
      if (accumulated.contains(id)) {
        statuses.add(
          FunctionPackageStatus(
            id: id,
            state: FunctionPackageState.alreadyRunning,
            detail: '安装前已启用',
          ),
        );
        continue;
      }
      final InstalledFunctionPackage? row = byId[id];
      if (row != null && !row.selectable) {
        statuses.add(
          FunctionPackageStatus(
            id: id,
            state: FunctionPackageState.unavailable,
            detail: row.reason ?? '宿主未给原因',
          ),
        );
        continue;
      }
      try {
        late _SelectReport report;
        late bool freshInstall;
        if (row != null) {
          // 已安装未启用：只提交启用，不再发 install（重复安装会被宿主判 400）。
          report = await _select(enabled: <String>[...accumulated, id]);
          freshInstall = false;
        } else {
          try {
            report = await _select(
              enabled: <String>[...accumulated, id],
              install: package.dir,
            );
            freshInstall = true;
          } on _ApiError catch (error) {
            final bool alreadyInstalled =
                error.code == 'install_failed' &&
                _looksAlreadyInstalled(error.message);
            if (!alreadyInstalled) rethrow;
            // 扫描与 POST 之间已被别的进程装上：退回只启用。
            report = await _select(enabled: <String>[...accumulated, id]);
            freshInstall = false;
          }
        }
        final String? failure = report.failed[id];
        if (failure != null) {
          // 宿主是「先落勾选再启动」（mods_routes.rs）：failed 里的 id 此刻仍在
          // enabled 里；不摘掉的话，失败包若是最后一个，宿主会保持 enabled=true
          // 却没有进程（界面/宿主状态/PID 不一致）。再交一次不带本 id 的勾选，
          // 顺带让宿主停掉它；清理失败不掩盖原启动失败。
          String detail = failure;
          try {
            await _select(enabled: <String>[...accumulated]);
          } catch (error) {
            detail = '$failure；摘除勾选失败：$error';
          }
          statuses.add(
            FunctionPackageStatus(
              id: id,
              state: FunctionPackageState.startFailed,
              detail: detail,
            ),
          );
          continue;
        }
        accumulated.add(id);
        installed.add(id);
        final bool started = report.started.contains(id);
        statuses.add(
          FunctionPackageStatus(
            id: id,
            state: FunctionPackageState.installed,
            detail: freshInstall
                ? (started ? '新安装并已启动' : '新安装并已启用')
                : (started ? '已安装，本次启用并启动' : '已安装，本次启用'),
          ),
        );
      } on _ApiError catch (error) {
        statuses.add(
          FunctionPackageStatus(
            id: id,
            state: FunctionPackageState.failed,
            detail: error.display,
          ),
        );
      } catch (error) {
        statuses.add(
          FunctionPackageStatus(
            id: id,
            state: FunctionPackageState.failed,
            detail: '$error',
          ),
        );
      }
    }
    // 全部结束后再次核对宿主持久化的启用状态。
    final List<InstalledFunctionPackage>? after = await _tryDiscover();
    if (after != null) {
      _reconcile(statuses: statuses, installed: installed, after: after);
    }
    return FunctionPackageInstallResult(
      installed: installed,
      message: statuses.map(_statusLine).join('\n'),
      statuses: statuses,
    );
  }

  /// 结束后的复检：installed / alreadyRunning 以宿主最终 enabled 为准。
  void _reconcile({
    required List<FunctionPackageStatus> statuses,
    required List<String> installed,
    required List<InstalledFunctionPackage> after,
  }) {
    final Map<String, InstalledFunctionPackage> rows =
        <String, InstalledFunctionPackage>{
          for (final InstalledFunctionPackage row in after) row.id: row,
        };
    for (int index = 0; index < statuses.length; index += 1) {
      final FunctionPackageStatus status = statuses[index];
      final bool needsCheck =
          status.state == FunctionPackageState.installed ||
          status.state == FunctionPackageState.alreadyRunning;
      if (!needsCheck) continue;
      final InstalledFunctionPackage? row = rows[status.id];
      if (row != null && row.enabled) continue;
      statuses[index] = FunctionPackageStatus(
        id: status.id,
        state: FunctionPackageState.failed,
        detail: row == null ? '结束后宿主发现列表里没有该包' : '结束后宿主未启用该包',
      );
      installed.remove(status.id);
    }
  }

  static String _statusLine(FunctionPackageStatus status) {
    switch (status.state) {
      case FunctionPackageState.installed:
        return '已安装并启用：${status.id}';
      case FunctionPackageState.alreadyRunning:
        return '已启用：${status.id}';
      case FunctionPackageState.startFailed:
        return '启动失败：${status.id}（${status.detail ?? '宿主未给原因'}）';
      case FunctionPackageState.unavailable:
        return '不可选：${status.id}（${status.detail ?? '宿主未给原因'}）';
      case FunctionPackageState.failed:
        return '安装失败：${status.id}（${status.detail ?? '未知错误'}）';
    }
  }

  FunctionPackageInstallResult _failedBeforeStart(String detail) {
    return FunctionPackageInstallResult(
      installed: const <String>[],
      message: '安装失败：$detail',
      statuses: const <FunctionPackageStatus>[],
    );
  }

  Future<List<InstalledFunctionPackage>> _discover() async {
    final String origin = 'http://127.0.0.1:$port';
    final http.Response resp = await client
        .get(
          Uri.parse('$origin/api/v1/mods/discovered'),
          headers: <String, String>{'Origin': origin},
        )
        .timeout(_discoveryTimeout);
    if (resp.statusCode != 200) {
      throw _ApiError(
        statusCode: resp.statusCode,
        message: 'GET /api/v1/mods/discovered 返回 ${resp.statusCode}',
      );
    }
    final Object? decoded = jsonDecode(resp.body);
    if (decoded is! Map) {
      throw const _ApiError(statusCode: 200, message: '功能包列表不是 JSON 对象');
    }
    final Object? rows = decoded['discovered'];
    if (rows is! List) {
      throw const _ApiError(statusCode: 200, message: '功能包列表缺少 discovered 数组');
    }
    final List<InstalledFunctionPackage> out = <InstalledFunctionPackage>[];
    for (final Object? row in rows) {
      final InstalledFunctionPackage? parsed =
          InstalledFunctionPackage.tryParse(row);
      if (parsed != null) out.add(parsed);
    }
    return out;
  }

  Future<List<InstalledFunctionPackage>?> _tryDiscover() async {
    try {
      return await _discover();
    } catch (_) {
      return null;
    }
  }

  Future<_SelectReport> _select({
    List<String>? enabled,
    String? install,
    String? uninstall,
    String? retry,
  }) async {
    final String origin = 'http://127.0.0.1:$port';
    final Map<String, Object> body = <String, Object>{};
    if (enabled != null) body['enabled'] = enabled;
    if (install != null) body['install'] = install;
    if (uninstall != null) body['uninstall'] = uninstall;
    if (retry != null) {
      body['toggle'] = {'id': retry, 'enabled': true, 'restart': true};
    }
    final http.Response resp = await client
        .post(
          Uri.parse('$origin/api/v1/mods/discovered'),
          headers: <String, String>{
            'Origin': origin,
            'Content-Type': 'application/json',
          },
          body: jsonEncode(body),
        )
        .timeout(_selectionTimeout);
    if (resp.statusCode != 200) {
      throw _apiErrorFrom(resp);
    }
    return _SelectReport.parse(resp.body);
  }

  static _ApiError _apiErrorFrom(http.Response resp) {
    String? code;
    String message = resp.body;
    try {
      final Object? decoded = jsonDecode(resp.body);
      if (decoded is Map) {
        final Object? error = decoded['error'];
        if (error is Map) {
          final Object? errorCode = error['code'];
          if (errorCode is String) code = errorCode;
          final Object? errorMessage = error['message'];
          if (errorMessage is String) message = errorMessage;
        }
      }
    } on FormatException {
      // 非 JSON 错误体：保留原始 body 作为消息。
    }
    return _ApiError(statusCode: resp.statusCode, code: code, message: message);
  }

  static bool _looksAlreadyInstalled(String message) {
    return message.contains('已经安装') ||
        message.contains('已安装') ||
        message.toLowerCase().contains('already installed');
  }

  void close() => client.close();

  static String _leaf(String path) {
    final int index = path.lastIndexOf(Platform.pathSeparator);
    return index < 0 ? path : path.substring(index + 1);
  }
}
