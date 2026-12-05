/// 启动器打开的原生会话窗口（M2 产品入口）。
///
/// 2026-11-27 第 2 轮：窗口从「只有状态和舞台」变成可用会话——
/// 输入框 + 发送、按句流式正文、显式保存设置、链路错误可见；
/// 舞台仍是宿主原生渲染的二进制帧（Live2DStage），动作状态从
/// /api/v1/render/state 的 preset 段轮询显示（应用/撤销都在那里）。
library;

import 'dart:async';

import 'package:flutter/material.dart';

import '../design/tokens.dart';
import '../live2d/live2d_stage.dart';
import '../ui/theme.dart';
import 'session_client.dart';

class SessionApp extends StatelessWidget {
  const SessionApp({required this.controller, super.key});

  final SessionController controller;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'Live2D-Ai 会话',
      theme: buildAppTheme(),
      home: SessionBody(controller: controller),
    );
  }
}

class SessionBody extends StatefulWidget {
  const SessionBody({required this.controller, super.key});

  final SessionController controller;

  @override
  State<SessionBody> createState() => _SessionBodyState();
}

class _SessionBodyState extends State<SessionBody> {
  final TextEditingController _input = TextEditingController();
  final ScrollController _scroll = ScrollController();
  Timer? _poll;
  Map<String, dynamic>? _renderState;

  SessionController get _client => widget.controller;

  @override
  void initState() {
    super.initState();
    _client.addListener(_onChange);
    _syncPolling();
  }

  /// 只有事件流连着才轮询渲染诊断；断开就停（也避免 widget 测试留 pending timer）。
  void _syncPolling() {
    if (_client.connected) {
      _poll ??= Timer.periodic(const Duration(seconds: 1), (_) {
        unawaited(_refreshRenderState());
      });
    } else {
      _poll?.cancel();
      _poll = null;
    }
  }

  @override
  void dispose() {
    _poll?.cancel();
    _client.removeListener(_onChange);
    _input.dispose();
    _scroll.dispose();
    super.dispose();
  }

  void _onChange() {
    if (!mounted) {
      return;
    }
    _syncPolling();
    setState(() {});
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (_scroll.hasClients) {
        _scroll.jumpTo(_scroll.position.maxScrollExtent);
      }
    });
  }

  Future<void> _refreshRenderState() async {
    if (!_client.connected) {
      return;
    }
    final Map<String, dynamic>? next = await _client.fetchRenderState();
    if (mounted) {
      setState(() {
        _renderState = next;
      });
    }
  }

  void _send() {
    final String text = _input.text.trim();
    if (text.isEmpty || _client.busy) {
      return;
    }
    _input.clear();
    unawaited(
      _client
          .send(text)
          .then((_) => _client.waitForTurn(const Duration(seconds: 90))),
    );
  }

  Future<void> _openSettings() async {
    final SessionSettings? next = await showDialog<SessionSettings>(
      context: context,
      builder: (BuildContext context) {
        return _SettingsDialog(initial: _client.settings);
      },
    );
    if (next == null) {
      return;
    }
    try {
      await _client.saveSettings(next);
      if (!mounted) {
        return;
      }
      ScaffoldMessenger.of(context)
          .showSnackBar(const SnackBar(content: Text('设置已保存')));
    } catch (error) {
      if (!mounted) {
        return;
      }
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('保存失败：$error')));
    }
  }

  String _presetLabel() {
    final Object? preset = _renderState == null
        ? null
        : _renderState!['preset'];
    if (preset is! Map) {
      return '动作 -';
    }
    final Object? face = preset['active_face'];
    final Object? gesture = preset['active_gesture'];
    final Object? remaining = preset['remaining_ms'];
    final String id = face is String
        ? face
        : (gesture is String ? gesture : '');
    if (id.isEmpty) {
      return '动作 -';
    }
    final String tail = remaining is num ? ' · 剩 ${remaining.round()}ms' : '';
    return '动作 $id$tail';
  }

  @override
  Widget build(BuildContext context) {
    final TextTheme text = Theme.of(context).textTheme;
    final SessionController client = widget.controller;
    return Scaffold(
      body: SafeArea(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            _header(text),
            if (client.errorText != null) _errorBanner(client.errorText!),
            const Expanded(flex: 5, child: ClipRect(child: Live2DStage())),
            const Divider(height: 1),
            Expanded(flex: 4, child: _chatList(text)),
            const Divider(height: 1),
            _inputRow(),
          ],
        ),
      ),
    );
  }

  Widget _header(TextTheme text) {
    final SessionController client = widget.controller;
    final String turn = client.busy ? '回复中' : (client.turnFailed ? '失败' : '空闲');
    final String clock = client.textSeq == null
        ? '句子 -'
        : '句子 ${client.textSeq} / 口型 ${client.audioSeq ?? 0}';
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        Space.s4,
        Space.s3,
        Space.s3,
        Space.s2,
      ),
      // C3（2026-12-06）：420 dip 窗口 + 200% 字号时，标题 + 4 个状态药丸
      // 的固定 Row 会向右溢出（实测 102 px）。状态信息改用 Wrap 自然换行，
      // 设置按钮钉在右侧；窗口足够宽时仍是单行，观感不变。
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: <Widget>[
          Expanded(
            child: Wrap(
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: Space.s2,
              runSpacing: Space.s2,
              children: <Widget>[
                Text('会话', style: text.titleMedium),
                _chip(client.connected ? '已连接' : '连接中'),
                _chip(turn),
                _chip(clock),
                _chip(_presetLabel()),
              ],
            ),
          ),
          IconButton(
            tooltip: '设置',
            onPressed: _openSettings,
            icon: const Icon(Icons.settings_outlined),
          ),
        ],
      ),
    );
  }

  Widget _chip(String label) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: Space.s2, vertical: 2),
      decoration: BoxDecoration(
        color: Colors.white10,
        borderRadius: BorderRadius.circular(999),
      ),
      child: Text(label, style: const TextStyle(fontSize: 11)),
    );
  }

  Widget _errorBanner(String message) {
    return Container(
      width: double.infinity,
      color: const Color(0x33FF5252),
      padding: const EdgeInsets.symmetric(
        horizontal: Space.s4,
        vertical: Space.s2,
      ),
      child: Row(
        children: <Widget>[
          Expanded(
            child: Text(
              message,
              style: const TextStyle(fontSize: 12),
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
            ),
          ),
        ],
      ),
    );
  }

  Widget _chatList(TextTheme text) {
    final List<Widget> items = <Widget>[];
    for (final ChatLine line in widget.controller.lines) {
      items.add(_bubble(text, line));
    }
    final SessionController client = widget.controller;
    if (client.assistant.isNotEmpty) {
      items.add(
        _bubble(
          text,
          ChatLine(
            role: 'assistant',
            text: client.assistant + (client.incomplete ? '（未收尾）' : ''),
          ),
        ),
      );
    } else if (client.busy) {
      items.add(
        const Padding(
          padding: EdgeInsets.all(Space.s3),
          child: Text('正在回复…', style: TextStyle(fontSize: 12)),
        ),
      );
    } else if (items.isEmpty) {
      items.add(
        Padding(
          padding: const EdgeInsets.all(Space.s4),
          child: Text('输入一句话开始对话。', style: text.bodyMedium),
        ),
      );
    }
    return ListView(
      controller: _scroll,
      padding: const EdgeInsets.all(Space.s3),
      children: items,
    );
  }

  Widget _bubble(TextTheme text, ChatLine line) {
    final bool user = line.role == 'user';
    return Align(
      alignment: user ? Alignment.centerRight : Alignment.centerLeft,
      child: Container(
        constraints: const BoxConstraints(maxWidth: 420),
        margin: const EdgeInsets.symmetric(vertical: 3),
        padding: const EdgeInsets.symmetric(
          horizontal: Space.s3,
          vertical: Space.s2,
        ),
        decoration: BoxDecoration(
          color: user ? const Color(0x33203A5C) : const Color(0x22FFFFFF),
          borderRadius: BorderRadius.circular(10),
        ),
        child: Text(line.text, style: text.bodyMedium),
      ),
    );
  }

  Widget _inputRow() {
    final bool disabled = widget.controller.busy;
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        Space.s3,
        Space.s2,
        Space.s3,
        Space.s3,
      ),
      child: Row(
        children: <Widget>[
          Expanded(
            child: TextField(
              controller: _input,
              enabled: !disabled,
              textInputAction: TextInputAction.send,
              onSubmitted: (_) => _send(),
              decoration: InputDecoration(
                hintText: disabled ? '正在回复…' : '输入一句话，回车发送',
                isDense: true,
              ),
            ),
          ),
          const SizedBox(width: Space.s2),
          FilledButton(
            onPressed: disabled ? null : _send,
            child: const Text('发送'),
          ),
        ],
      ),
    );
  }
}

/// 设置对话框：只读当前值 → 用户改 → 返回新值，由调用方显式保存。
class _SettingsDialog extends StatefulWidget {
  const _SettingsDialog({required this.initial});

  final SessionSettings initial;

  @override
  State<_SettingsDialog> createState() => _SettingsDialogState();
}

class _SettingsDialogState extends State<_SettingsDialog> {
  late final TextEditingController _llmBase;
  late final TextEditingController _llmModel;
  late final TextEditingController _ttsBase;
  late final TextEditingController _ttsVoice;
  late bool _devMode;

  @override
  void initState() {
    super.initState();
    _llmBase = TextEditingController(text: widget.initial.llmBaseUrl);
    _llmModel = TextEditingController(text: widget.initial.llmModel);
    _ttsBase = TextEditingController(text: widget.initial.ttsBaseUrl);
    _ttsVoice = TextEditingController(text: widget.initial.ttsVoice);
    _devMode = widget.initial.devMode;
  }

  @override
  void dispose() {
    _llmBase.dispose();
    _llmModel.dispose();
    _ttsBase.dispose();
    _ttsVoice.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('会话设置'),
      content: SizedBox(
        width: 520,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              TextField(
                controller: _llmBase,
                decoration: const InputDecoration(
                  labelText: 'LLM base_url',
                  hintText: 'https://api.deepseek.com/v1',
                ),
              ),
              TextField(
                controller: _llmModel,
                decoration: const InputDecoration(labelText: 'LLM 模型'),
              ),
              TextField(
                controller: _ttsBase,
                decoration: const InputDecoration(
                  labelText: 'TTS base_url',
                  hintText: 'http://127.0.0.1:8011/v1',
                ),
              ),
              TextField(
                controller: _ttsVoice,
                decoration: const InputDecoration(labelText: 'TTS 音色'),
              ),
              SwitchListTile(
                value: _devMode,
                onChanged: (bool value) => setState(() => _devMode = value),
                title: const Text('dev_mode'),
                contentPadding: EdgeInsets.zero,
              ),
            ],
          ),
        ),
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: () {
            Navigator.of(context).pop(
              SessionSettings(
                llmBaseUrl: _llmBase.text.trim(),
                llmModel: _llmModel.text.trim(),
                ttsBaseUrl: _ttsBase.text.trim(),
                ttsVoice: _ttsVoice.text.trim(),
                devMode: _devMode,
              ),
            );
          },
          child: const Text('保存'),
        ),
      ],
    );
  }
}
