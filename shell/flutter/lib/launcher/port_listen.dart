/// 从 netstat 文本里看出谁占着端口。不跑命令，方便单测。
library;

class ListenerHit {
  const ListenerHit({
    required this.address,
    required this.port,
    required this.pid,
  });

  final String address;
  final int port;
  final int pid;
}

/// 解析 `netstat -ano -p tcp`。认 `LISTENING`，也认中文系统的「侦听」。
List<ListenerHit> parseNetstatListeners(String text) {
  final RegExp row = RegExp(
    r'^\s*TCP\s+(\S+):(\d+)\s+\S+\s+(?:LISTENING|侦听)\s+(\d+)\s*$',
    multiLine: true,
  );
  final List<ListenerHit> hits = <ListenerHit>[];
  for (final RegExpMatch match in row.allMatches(text)) {
    final int? port = int.tryParse(match.group(2)!);
    final int? pid = int.tryParse(match.group(3)!);
    if (port == null || pid == null) continue;
    hits.add(ListenerHit(address: match.group(1)!, port: port, pid: pid));
  }
  return hits;
}

/// 同一端口多条时，优先 127.0.0.1。
ListenerHit? listenerOnPort(String netstat, int port) {
  ListenerHit? fallback;
  for (final ListenerHit hit in parseNetstatListeners(netstat)) {
    if (hit.port != port) continue;
    if (hit.address == '127.0.0.1') return hit;
    fallback ??= hit;
  }
  return fallback;
}

/// tasklist `/FO CSV` 里取出映像名。对不上就 null。
String? imageNameFromTasklist(String csv, int pid) {
  final String needle = ',"$pid",';
  for (final String raw in csv.split('\n')) {
    final String line = raw.trim();
    if (!line.contains(needle)) continue;
    final RegExpMatch? name = RegExp(r'^"([^"]+)"').firstMatch(line);
    if (name != null) return name.group(1);
  }
  return null;
}

String occupantMessage({
  required int port,
  required ListenerHit hit,
  String? imageName,
}) {
  if (imageName == null || imageName.isEmpty) {
    return '端口 $port 已被占用（pid ${hit.pid}）';
  }
  return '端口 $port 已被占用（pid ${hit.pid}，进程 $imageName）';
}

bool looksLikeBindFailure(String output) {
  final String text = output.toLowerCase();
  return output.contains('绑定') ||
      output.contains('占用') ||
      text.contains('address already in use') ||
      text.contains('10048') ||
      text.contains('only one usage');
}

String outputTail(String output) {
  final lines = output.trim().split(RegExp(r'\r?\n'));
  final tail = lines.skip((lines.length - 12).clamp(0, lines.length)).join('\n');
  const limit = 2048;
  return tail.length <= limit ? tail : tail.substring(tail.length - limit);
}
