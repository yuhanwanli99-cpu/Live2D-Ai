/// 发布包里的功能包安装（M5 验收修复：启动器必须有安装入口）。
///
/// 启动器同级 `mods-packages/<dir>/` 下每个目录是一份 schema 1/2 进程 Mod
/// 发行物（`mod.toml` + 入口 exe）。宿主就绪时把它装进宿主 `mods/` 并启用；
/// 没有功能包时返回明确提示，不静默。
library;

import 'dart:convert';
import 'dart:io';

import 'package:http/http.dart' as http;

/// 发布包里的功能包目录名（与启动器 exe 同级）。
const String functionPackagesFolder = 'mods-packages';

class FunctionPackageInstallResult {
  const FunctionPackageInstallResult({
    required this.installed,
    required this.message,
  });

  final List<String> installed;
  final String message;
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

  /// 启动器 exe 所在目录（功能包目录与它同级）。
  static String? exeDir() {
    final String exe = Platform.resolvedExecutable;
    final int index = exe.lastIndexOf(Platform.pathSeparator);
    return index > 0 ? exe.substring(0, index) : null;
  }

  /// `mods-packages/` 下每个含 `mod.toml` 的子目录。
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
    return dirs;
  }

  /// 从清单读 `id`（安装目录名 = id；发布物目录可带版本号）。
  String? manifestId(String dir) {
    final String sep = Platform.pathSeparator;
    final File manifest = File('$dir${sep}mod.toml');
    if (!manifest.existsSync()) return null;
    final RegExpMatch? match = RegExp(
      r'^\s*id\s*=\s*"([a-z0-9-]+)"',
      multiLine: true,
    ).firstMatch(manifest.readAsStringSync());
    return match?.group(1);
  }

  /// 安装并启用全部功能包；已有启用项保持不变。
  Future<FunctionPackageInstallResult> installAll() async {
    final List<String> dirs = candidateDirs();
    if (dirs.isEmpty) {
      return const FunctionPackageInstallResult(
        installed: <String>[],
        message: '没有找到功能包目录 $functionPackagesFolder/',
      );
    }
    final List<String> enabled = await _enabledIds();
    final List<String> installed = <String>[];
    final List<String> errors = <String>[];
    for (final String dir in dirs) {
      final String? id = manifestId(dir);
      if (id == null) {
        errors.add('${_leaf(dir)}：清单缺少 id');
        continue;
      }
      try {
        await _post('/api/v1/mods/discovered', <String, Object>{
          'enabled': enabled,
          'install': dir,
        });
        await _post('/api/v1/mods/discovered', <String, Object>{
          'enabled': <String>[...enabled, id],
        });
        installed.add(id);
      } catch (error) {
        errors.add('$id：$error');
      }
    }
    if (installed.isEmpty) {
      return FunctionPackageInstallResult(
        installed: installed,
        message: errors.isEmpty ? '没有可安装的功能包' : '安装失败：${errors.join('；')}',
      );
    }
    final String tail = errors.isEmpty ? '' : '（失败：${errors.join('；')}）';
    return FunctionPackageInstallResult(
      installed: installed,
      message: '已安装并启用：${installed.join('、')}$tail',
    );
  }

  Future<List<String>> _enabledIds() async {
    final String origin = 'http://127.0.0.1:$port';
    final http.Response resp = await client.get(
      Uri.parse('$origin/api/v1/mods/discovered'),
      headers: <String, String>{'Origin': origin},
    );
    if (resp.statusCode != 200) return const <String>[];
    final Object? decoded = jsonDecode(resp.body);
    if (decoded is! Map) return const <String>[];
    final Object? rows = decoded['discovered'];
    if (rows is! List) return const <String>[];
    final List<String> out = <String>[];
    for (final Object? row in rows) {
      if (row is Map && row['enabled'] == true && row['id'] is String) {
        out.add(row['id'] as String);
      }
    }
    return out;
  }

  Future<void> _post(String path, Map<String, Object> body) async {
    final String origin = 'http://127.0.0.1:$port';
    final http.Response resp = await client.post(
      Uri.parse('$origin$path'),
      headers: <String, String>{
        'Origin': origin,
        'Content-Type': 'application/json',
      },
      body: jsonEncode(body),
    );
    if (resp.statusCode != 200) {
      throw HttpException('HTTP ${resp.statusCode}: ${resp.body}');
    }
  }

  void close() => client.close();

  static String _leaf(String path) {
    final int index = path.lastIndexOf(Platform.pathSeparator);
    return index < 0 ? path : path.substring(index + 1);
  }
}
