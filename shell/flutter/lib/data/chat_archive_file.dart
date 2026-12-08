import 'dart:convert';
import 'dart:io';

import '../chat/chat_session.dart';
import '../launcher/config_dir.dart';
import '../launcher/launcher_io.dart' show directoryIsWritable;

/// Native history uses the shared chat archive format inside the portable data root.
class SessionHistoryFile {
  SessionHistoryFile(this.file);

  final File file;
  static const int _maxBytes = 32 * 1024 * 1024;
  File get _previous => File('${file.path}.previous');

  static SessionHistoryFile? desktop() {
    final String executable = Platform.resolvedExecutable;
    final String? besideExe = parentDir(executable);
    final String? directory =
        besideExe != null && File('$besideExe/live2d-ai.toml').existsSync()
        ? besideExe
        : chooseConfigDir(
            exePath: executable,
            env: Platform.environment,
            writable: directoryIsWritable,
          );
    return directory == null
        ? null
        : SessionHistoryFile(File('$directory/home/native-chat-history.json'));
  }

  static Future<ChatSessionStore> readImport(File source) async {
    final List<int> bytes = await source
        .openRead(0, _maxBytes + 1)
        .fold(<int>[], (List<int> all, List<int> chunk) => all..addAll(chunk));
    if (bytes.length > _maxBytes) {
      throw const FormatException('会话文件超过容量上限。');
    }
    final Object? data = jsonDecode(utf8.decode(bytes));
    if (data is! Map ||
        (data['version'] != kChatStoreVersion &&
            data['version'] != kChatStoreLegacyVersion) ||
        data['sessions'] is! List) {
      throw const FormatException('请选择由 Live2D-Ai 导出的会话文件。');
    }
    final List<dynamic> raw = data['sessions'] as List<dynamic>;
    final ChatSessionStore snapshot = ChatSessionStore.fromJson(data);
    final Set<String> ids = <String>{};
    if (snapshot.sessions.length != raw.length ||
        snapshot.trimNotice != null ||
        raw.any((Object? item) => item is! Map || item['messages'] is! List) ||
        snapshot.sessions.asMap().entries.any(
          (entry) =>
              !ids.add(entry.value.id) ||
              entry.value.messages.length !=
                  (raw[entry.key]['messages'] as List).length,
        )) {
      throw const FormatException('会话文件含损坏、重复或超出上限的记录。');
    }
    return snapshot;
  }

  Future<ChatSessionStore> load() async {
    if (!await file.exists() && !await _previous.exists()) {
      return ChatSessionStore.empty();
    }
    return _locked(_read);
  }

  /// Merge one operation into the latest archive while holding the process lock.
  Future<({ChatSessionStore store, bool previousRetained})> update(
    void Function(ChatSessionStore) edit,
  ) => _locked(() async {
    final ChatSessionStore next = await _read();
    edit(next);
    final bool previousRetained = await _write(next);
    return (store: next, previousRetained: previousRetained);
  });

  Future<void> saveSnapshot({required String previous, required String next}) =>
      _locked(() async {
        if (jsonEncode((await _read()).toJson()) != previous) {
          throw StateError('另一个窗口已修改会话存档，旧记录已保留');
        }
        await _write(ChatSessionStore.fromJson(jsonDecode(next)));
      });

  Future<T> _locked<T>(Future<T> Function() action) async {
    await file.parent.create(recursive: true);
    final RandomAccessFile lock = await File('${file.path}.lock')
        .open(mode: FileMode.append);
    try {
      await lock.lock(FileLock.blockingExclusive);
      return await action();
    } finally {
      await lock.close();
    }
  }

  Future<ChatSessionStore> _read() async {
    final File source = await file.exists() ? file : _previous;
    if (!await source.exists()) return ChatSessionStore.empty();
    if (await source.length() > _maxBytes) {
      throw const FormatException('会话存档超过容量');
    }
    final Object? data = jsonDecode(await source.readAsString());
    if (data is! Map ||
        (data['version'] != kChatStoreVersion &&
            data['version'] != kChatStoreLegacyVersion) ||
        data['sessions'] is! List) {
      throw const FormatException('会话存档格式无法识别');
    }
    return ChatSessionStore.fromJson(data);
  }

  Future<bool> _write(ChatSessionStore next) async {
    final List<int> bytes = utf8.encode(jsonEncode(next.toJson()));
    if (bytes.length > _maxBytes) throw const FileSystemException('会话存档超过容量');
    final File temporary = File('${file.path}.next');
    await temporary.writeAsBytes(bytes, flush: true);
    // On Windows preserve the previous complete archive across the replacement.
    // The next successful write removes the previous snapshot.
    if (await file.exists()) {
      await file.rename(_previous.path);
    }
    await temporary.rename(file.path);
    try {
      if (await _previous.exists()) await _previous.delete();
      return false;
    } on FileSystemException {
      // The update already committed. Report the retained snapshot without
      // replaying an append on the next change.
      return true;
    }
  }
}
