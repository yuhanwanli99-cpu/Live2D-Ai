import 'dart:async';
import 'dart:convert';

import 'package:flutter/widgets.dart';

import '../api/api_client.dart';

enum SharedDraftResult {
  ready(null),
  tooLarge('草稿超过 32 KiB，请缩短文本后再切换。'),
  conflict('桌宠端的草稿已改变。请先复制留存当前文本，或在主窗口发送后再切换。'),
  unavailable('当前宿主不支持草稿交接。请在主窗口发送或复制保存草稿，或升级宿主。'),
  failed('无法确认草稿已保存。请检查宿主连接后重试，或先复制保存草稿。'),
  edited('草稿在保存期间有改动，请再次点击切换。'),
  composing('请先完成输入法选词，再切换到桌宠。');

  const SharedDraftResult(this.message);

  final String? message;
}

/// 主窗口的输入框只在收到当前文本的确认后才能交给桌宠。
class SharedDraft {
  SharedDraft(this._input, this._api, {required Duration debounce})
    : _debounce = debounce,
      _text = _input.text,
      _generation = _input.text.isEmpty ? 0 : 1 {
    _input.addListener(_onInput);
    unawaited(_syncSharedDraft(initial: true));
  }

  static const _maxBytes = 32 * 1024;
  final TextEditingController _input;
  final ApiClient _api;
  final Duration _debounce;
  String _text;
  int _generation;
  int _confirmedGeneration = 0;
  int? _revision;
  bool _conflict = false;
  bool _wasComposing = false;
  bool _switching = false;
  bool _disposed = false;
  Timer? _timer;
  Future<SharedDraftResult>? _pending;

  bool get _composing =>
      _input.value.isComposingRangeValid && !_input.value.composing.isCollapsed;

  void _onInput() {
    final changed = _input.text != _text;
    final wasComposing = _wasComposing;
    _wasComposing = _composing;
    if (changed) {
      _text = _input.text;
      _generation++;
    }
    if (_wasComposing) {
      _timer?.cancel();
    } else if ((changed || wasComposing) &&
        _generation != _confirmedGeneration) {
      _timer?.cancel();
      _timer = Timer(_debounce, () => unawaited(_syncSharedDraft()));
    }
  }

  Future<SharedDraftResult> _syncSharedDraft({
    bool initial = false,
    bool handoff = false,
  }) async {
    // 初始化、自动保存和切换共用一条写入链。等待时可能有新的请求先接上。
    while (_pending != null) {
      await _pending;
    }
    if (_disposed) return SharedDraftResult.failed;
    if (_composing) return SharedDraftResult.composing;
    if (!initial && !handoff && _generation == _confirmedGeneration) {
      return SharedDraftResult.ready;
    }
    if (!initial && utf8.encode(_text).length > _maxBytes) {
      return SharedDraftResult.tooLarge;
    }
    final request = _exchange(initial: initial);
    _pending = request;
    try {
      return await request;
    } finally {
      _pending = null;
    }
  }

  Future<SharedDraftResult> _exchange({required bool initial}) async {
    try {
      if (_revision == null || _conflict) {
        final draft = await _api.sharedDraft();
        if (_disposed) return SharedDraftResult.failed;
        if (draft == null) return SharedDraftResult.unavailable;
        if (_generation == 0) {
          _revision = draft.revision;
          _text = draft.text;
          if (_input.text != _text) _input.text = _text;
          return SharedDraftResult.ready;
        }
        if (draft.text != _text && (_conflict || draft.text.isNotEmpty)) {
          _conflict = true;
          return SharedDraftResult.conflict;
        }
        _conflict = false;
        _revision = draft.revision;
      }
      if (initial) return SharedDraftResult.ready;
      if (_composing) return SharedDraftResult.composing;
      final sent = _text;
      final generation = _generation;
      if (utf8.encode(sent).length > _maxBytes)
        return SharedDraftResult.tooLarge;
      final revision = _revision!;
      final draft = await _api.sharedDraft(text: sent, revision: revision);
      if (_disposed) return SharedDraftResult.failed;
      if (draft == null) return SharedDraftResult.unavailable;
      if (draft.text != sent || draft.revision < revision) {
        // 后续只读，避免自动采用另一端的版本并覆盖它的文本。
        _conflict = true;
        return SharedDraftResult.conflict;
      }
      _revision = draft.revision;
      _confirmedGeneration = generation;
      return generation == _generation
          ? SharedDraftResult.ready
          : SharedDraftResult.edited;
    } on Exception {
      return SharedDraftResult.failed;
    }
  }

  Future<SharedDraftResult> switchToDeskPet(
    Future<void> Function() switchMode,
  ) async {
    if (_switching || _disposed) return SharedDraftResult.ready;
    _switching = true;
    _timer?.cancel();
    try {
      if (_text.isNotEmpty || _generation != 0) {
        final result = await _syncSharedDraft(handoff: true);
        if (_disposed) return SharedDraftResult.ready;
        if (_composing) return SharedDraftResult.composing;
        if (_text.isNotEmpty) {
          if (result != SharedDraftResult.ready) return result;
          if (_generation != _confirmedGeneration)
            return SharedDraftResult.edited;
        }
      }
      await switchMode();
      return SharedDraftResult.ready;
    } finally {
      _switching = false;
    }
  }

  void dispose() {
    _disposed = true;
    _timer?.cancel();
    _input.removeListener(_onInput);
  }
}
