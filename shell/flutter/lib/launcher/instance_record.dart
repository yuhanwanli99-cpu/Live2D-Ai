/// 启动器记下的那一份宿主：pid、端口、可执行文件路径。
library;

import 'dart:convert';

/// 单实例记录。坏 JSON 当成没有记录。
class InstanceRecord {
  const InstanceRecord({
    required this.pid,
    required this.port,
    required this.exePath,
    this.birth,
    this.launchId,
  });

  final int pid;
  final int port;
  final String exePath;
  final int? birth;
  final String? launchId;

  bool sameInstance(InstanceRecord other) =>
      pid == other.pid &&
      port == other.port &&
      exePath == other.exePath &&
      birth == other.birth &&
      launchId == other.launchId;

  String encode() => jsonEncode(<String, Object?>{
    'pid': pid,
    'port': port,
    'exe': exePath,
    'birth': birth,
    'launch_id': launchId,
  });

  static InstanceRecord? tryParse(String text) {
    final Object? decoded;
    try {
      decoded = jsonDecode(text);
    } catch (_) {
      return null;
    }
    if (decoded is! Map) return null;
    final Object? pid = decoded['pid'];
    final Object? port = decoded['port'];
    final Object? exe = decoded['exe'];
    if (pid is! int || pid <= 0) return null;
    if (port is! int || port < 1 || port > 65535) return null;
    if (exe is! String || exe.trim().isEmpty) return null;
    if (decoded['birth'] != null && decoded['birth'] is! int) return null;
    if (decoded['launch_id'] != null && decoded['launch_id'] is! String) {
      return null;
    }
    return InstanceRecord(
      pid: pid,
      port: port,
      exePath: exe,
      birth: decoded['birth'] as int?,
      launchId: decoded['launch_id'] as String?,
    );
  }
}
