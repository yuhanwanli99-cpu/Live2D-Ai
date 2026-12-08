part of 'package:live2d_ai_shell/main.dart';

extension _DesktopHistory on _ShellRootState {
  void _saveSessions(ChatSessionStore store) {
    final snapshot = jsonEncode(store.toJson());
    _archiveWrites = _archiveWrites.then((_) async {
      try {
        await widget.archive.saveSnapshot(
          previous: _savedArchive,
          next: snapshot,
        );
        _savedArchive = snapshot;
        store.clearSaveFailure();
      } catch (_) {
        store.markSaveFailed();
      }
      if (mounted) _rebuild(() {});
    });
  }

  Future<void> _exportSessions() async {
    try {
      await downloadChatArchive(_chat.sessions);
    } catch (error) {
      _historyMessage('导出会话失败：$error');
    }
  }

  Future<void> _importSessions() async {
    try {
      final file = await openFile(acceptedTypeGroups: [jsonFiles]);
      if (file == null || !mounted) return;
      final incoming = await SessionHistoryFile.readImport(File(file.path));
      if (!mounted) return;
      final store = _chat.sessions;
      final known = store.sessions.map((session) => session.id).toSet();
      final newSessions = incoming.sessions
          .where((session) => !known.contains(session.id))
          .toList();
      if (store.sessions.length + newSessions.length >
          ChatSessionStore.maxSessions) {
        _historyMessage('会话数量超过上限，请先整理现有会话。');
        return;
      }
      store.sessions.addAll(newSessions);
      if (store.activeId == null && newSessions.isNotEmpty) {
        _chat.selectSession(newSessions.first.id);
      } else {
        _saveSessions(store);
      }
      await _archiveWrites;
      _historyMessage(
        store.saveFailed ? '会话存档写入失败。' : '已导入 ${newSessions.length} 个会话。',
      );
    } catch (error) {
      _historyMessage('导入会话失败：$error');
    }
  }

  void _historyMessage(String message) {
    if (!mounted) return;
    ScaffoldMessenger.of(context)
        .showSnackBar(SnackBar(content: Text(message)));
  }
}
