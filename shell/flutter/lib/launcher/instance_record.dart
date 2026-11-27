/// 启动器记下的那一份宿主：pid、端口、可执行文件路径。
library;

import 'dart:convert';

/// 单实例记录。坏 JSON 当成没有记录，由调用方删掉文件。
class InstanceRecord {
  const InstanceRecord({
    required this.pid,
    required this.port,
    required this.exePath,
  });

  final int pid;
  final int port;
  final String exePath;

  String encode() =>
      jsonEncode(<String, Object>{'pid': pid, 'port': port, 'exe': exePath});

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
    if (port is! int || port < 1024 || port > 65535) return null;
    if (exe is! String || exe.trim().isEmpty) return null;
    return InstanceRecord(pid: pid, port: port, exePath: exe);
  }
}
