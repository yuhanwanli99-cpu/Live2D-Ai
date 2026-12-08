part of 'session_client.dart';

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
