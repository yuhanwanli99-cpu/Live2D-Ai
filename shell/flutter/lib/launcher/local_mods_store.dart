/// 离线使用宿主同一套清单扫描和事务写入，子进程不启动服务。
library;

import 'dart:convert';
import 'dart:io';

import 'config_dir.dart';
import 'function_packages.dart';

class LocalModsStore {
  const LocalModsStore(this.hostExe);

  final String hostExe;

  Future<List<InstalledFunctionPackage>> listInstalled() async {
    final response = await _run(['list']);
    return (response['discovered'] as List)
        .map(InstalledFunctionPackage.tryParse)
        .whereType<InstalledFunctionPackage>()
        .toList();
  }

  Future<void> setEnabled(String modId, bool enabled) async {
    final response = await _run(['set', modId, '$enabled']);
    if (response['enabled'] != enabled) {
      throw StateError('${response['path'] ?? hostExe}：$modId 开关回读不一致');
    }
  }

  Future<Map<String, Object?>> _run(List<String> args) async {
    final child = await Process.start(
      hostExe,
      ['--local-mods', ...args],
      workingDirectory: parentDir(hostExe),
      mode: ProcessStartMode.detachedWithStdio,
    );
    await child.stdin.close();
    final streams = await Future.wait([
      utf8.decoder.bind(child.stdout).join(),
      utf8.decoder.bind(child.stderr).join(),
    ]).timeout(const Duration(seconds: 8));
    if (streams[1].trim().isNotEmpty) throw StateError(streams[1].trim());
    try {
      return jsonDecode(streams[0]) as Map<String, Object?>;
    } catch (_) {
      throw StateError('$hostExe：未返回离线功能包结果，请检查宿主版本');
    }
  }
}
