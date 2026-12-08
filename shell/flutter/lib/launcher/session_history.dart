part of 'session_client.dart';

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

class _HistoryImportLimit implements Exception {
  const _HistoryImportLimit();

  @override
  String toString() => '导入后会话将超过 ${ChatSessionStore.maxSessions} 个，请先整理会话。';
}

extension SessionHistoryActions on SessionController {
  ChatSessionStore get sessions => _sessions;
  String? get historyNotice => _historyNotice;
  bool get historyUpdating => _historyUpdating;

  String get transcript => <String>[
    for (final ChatLine line in lines)
      '${switch (line.role) {
        'user' => '你',
        'assistant' => '助手',
        _ => '系统',
      }}\n${line.text}',
    if (assistant.isNotEmpty) '助手\n$assistant',
  ].join('\n\n');

  Future<void> enableLocalHistory({SessionHistoryFile? file}) async {
    _historyFile ??= file ?? SessionHistoryFile.desktop();
    if (_historyFile == null) {
      _historyNotice = '找不到本机会话存档目录';
      _notify();
      return;
    }
    await loadHistory();
  }

  Future<void> loadHistory() async {
    final SessionHistoryFile? file = _historyFile;
    if (file == null || _pendingUser != null || _historyUpdating) return;
    _historyUpdating = true;
    try {
      _sessions = await file.load();
      _restoreActiveHistory();
      _historyNotice = _sessions.trimNotice;
    } on Object {
      _historyNotice = '本机会话存档暂时无法读取，原有文件已保留';
    } finally {
      _historyUpdating = false;
      _notify();
    }
  }

  Future<int> importWebHistory(String path) async {
    if (_historyFile == null) {
      throw StateError('本机会话存档不可用。');
    }
    final ChatSessionStore incoming = await SessionHistoryFile.readImport(
      File(path),
    );
    int imported = 0;
    await _editHistory((ChatSessionStore store) {
      final Set<String> known = {
        for (final session in store.sessions) session.id,
      };
      final List<ChatSession> additions = incoming.sessions
          .where((ChatSession session) => !known.contains(session.id))
          .toList();
      if (store.sessions.length + additions.length >
          ChatSessionStore.maxSessions) {
        throw const _HistoryImportLimit();
      }
      store.sessions.addAll(additions);
      store.activeId ??= incoming.activeId ?? additions.firstOrNull?.id;
      imported = additions.length;
    }, syncHost: true);
    return imported;
  }

  Future<void> createSession() => _editHistory((ChatSessionStore store) {
    store.create();
  }, syncHost: true);

  Future<void> selectSession(String id) =>
      _editHistory((ChatSessionStore store) {
        store.select(id);
      }, syncHost: true);

  Future<void> renameSession(String id, String title) =>
      _editHistory((ChatSessionStore store) {
        store.rename(id, title, now: DateTime.now());
      });

  Future<void> deleteSession(String id) =>
      _editHistory((ChatSessionStore store) {
        store.delete(id);
      }, syncHost: true);

  Future<void> clearHistory() {
    final String? id = sessions.activeId;
    return _editHistory((ChatSessionStore store) {
      if (id == null || (store.activeId != id && !store.select(id))) return;
      store.clearActive();
    }, syncHost: true);
  }

  Future<void> _editHistory(
    void Function(ChatSessionStore) edit, {
    bool syncHost = false,
    bool preserveInMemory = false,
  }) async {
    if (_historyUpdating || _pendingUser != null || busy) {
      throw StateError('请等当前回复结束后再修改会话');
    }
    _historyUpdating = true;
    _notify();
    try {
      final SessionHistoryFile? file = _historyFile;
      bool previousRetained = false;
      if (file == null) {
        edit(_sessions);
      } else {
        final result = await file.update((ChatSessionStore store) {
          for (final operation in _unsavedHistory) {
            operation(store);
          }
          edit(store);
        });
        _sessions = result.store;
        previousRetained = result.previousRetained;
        _unsavedHistory.clear();
      }
      _historyNotice = previousRetained
          ? '会话已保存，旧存档备份暂时无法移除'
          : sessions.trimNotice;
      _restoreActiveHistory();
      if (syncHost && connected) {
        unawaited(settingsApi.setActiveSession(sessions.activeId));
      }
    } on _HistoryImportLimit {
      rethrow;
    } on Object {
      _historyNotice = '会话存档写入失败，尚未保存的内容只保留在本窗口';
      if (!preserveInMemory) throw const FileSystemException('会话存档写入失败');
      edit(_sessions);
      _unsavedHistory.add(edit);
      _restoreActiveHistory();
    } finally {
      _historyUpdating = false;
      _notify();
    }
  }

  void _restoreActiveHistory() {
    final List<ChatMessage> messages = sessions.active?.messages ?? [];
    lines
      ..clear()
      ..addAll(
        messages.map(
          (ChatMessage message) => ChatLine(
            role: message.role.name,
            reasoning: message.reasoning,
            text: message.unfinished ? '${message.text}（未收尾）' : message.text,
          ),
        ),
      );
    history
      ..clear()
      ..addAll(
        buildChatHistory(messages).map(
          (ChatHistoryEntry entry) =>
              SessionTurn(role: entry.role, text: entry.text),
        ),
      );
  }
}
