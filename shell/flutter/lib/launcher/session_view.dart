import 'dart:async';

import 'package:flutter/material.dart';

import '../api/models_api.dart';
import '../design/breakpoints.dart';
import '../design/tokens.dart';
import '../live2d/live2d_stage.dart';
import '../ui/theme.dart';
import 'session_client.dart';
import 'session_models_dialog.dart';
import 'session_settings_dialog.dart';

class SessionApp extends StatelessWidget {
  const SessionApp({required this.controller, this.connect, super.key});

  final SessionController controller;
  final Future<void> Function()? connect;

  @override
  Widget build(BuildContext context) => MaterialApp(
    title: 'Live2D-Ai 会话',
    debugShowCheckedModeBanner: false,
    theme: buildAppTheme(),
    home: SessionBody(controller: controller, connect: connect),
  );
}

class SessionBody extends StatefulWidget {
  const SessionBody({required this.controller, this.connect, super.key});

  final SessionController controller;
  final Future<void> Function()? connect;

  @override
  State<SessionBody> createState() => _SessionBodyState();
}

class _SessionBodyState extends State<SessionBody> {
  final TextEditingController _input = TextEditingController();
  final ScrollController _scroll = ScrollController();
  final FocusNode _composer = FocusNode();
  final GlobalKey<Live2DStageState> _stageKey = GlobalKey<Live2DStageState>();
  bool _connecting = false;
  bool _submitting = false;
  bool _requestPending = false;
  bool _stopping = false;
  String? _startupError;
  String? _stageNotice;
  String? _stageError;
  String? _modelName;
  String? _loadedId;

  SessionController get _client => widget.controller;

  @override
  void initState() {
    super.initState();
    _client.addListener(_onChange);
    if (widget.connect != null) unawaited(_connect());
  }

  @override
  void dispose() {
    _client.removeListener(_onChange);
    _input.dispose();
    _scroll.dispose();
    _composer.dispose();
    super.dispose();
  }

  Future<void> _connect() async {
    if (_connecting) return;
    setState(() {
      _connecting = true;
      _startupError = null;
    });
    try {
      await widget.connect?.call();
    } catch (error) {
      if (mounted) _startupError = error.toString();
    } finally {
      if (mounted) setState(() => _connecting = false);
    }
  }

  void _onChange() {
    if (!mounted) return;
    final bool follow =
        !_scroll.hasClients || _scroll.position.extentAfter < Space.s8;
    setState(() {});
    if (follow) _followLatest();
  }

  void _followLatest() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _scroll.hasClients) {
        _scroll.jumpTo(_scroll.position.maxScrollExtent);
      }
    });
  }

  Future<void> _send() async {
    final String draft = _input.text;
    final TextRange composing = _input.value.composing;
    if (draft.trim().isEmpty ||
        !_client.connected ||
        _submitting ||
        (composing.isValid && !composing.isCollapsed)) {
      return;
    }
    setState(() {
      _submitting = true;
      _requestPending = true;
    });
    _followLatest();
    try {
      final bool accepted = await _client.send(draft);
      if (!mounted) return;
      setState(() => _requestPending = false);
      if (!accepted) return;
      if (_input.text == draft) _input.clear();
      await _client.waitForTurn(const Duration(seconds: 90));
    } finally {
      if (mounted) {
        setState(() {
          _submitting = false;
          _requestPending = false;
        });
        _composer.requestFocus();
      }
    }
  }

  Future<void> _stop() async {
    setState(() => _stopping = true);
    try {
      await _client.stopTurn();
    } catch (error) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text('$error')));
      }
    } finally {
      if (mounted) setState(() => _stopping = false);
    }
  }

  Future<void> _openSettings() => showDialog<void>(
    context: context,
    builder: (BuildContext context) =>
        SessionSettingsDialog(controller: _client),
  );

  Future<void> _openModels() => showDialog<void>(
    context: context,
    builder: (BuildContext context) =>
        SessionModelsDialog(models: _client.models),
  );

  void _setNotice(String? notice) {
    if (!mounted || _stageNotice == notice) return;
    setState(() {
      _stageNotice = notice;
      if (notice != null) {
        _modelName = null;
        _loadedId = null;
        _stageError = null;
      }
    });
  }

  Future<void> _showLoadedModel(String? id) async {
    if (!mounted) return;
    setState(() {
      _loadedId = id;
      _modelName = null;
      _stageError = null;
    });
    if (id == null) return;
    try {
      final List<ModelInfo> models = await _client.models.list();
      for (final ModelInfo model in models) {
        if (model.id == id && mounted && _loadedId == id) {
          setState(() => _modelName = model.displayName);
          break;
        }
      }
    } catch (_) {
      // An unavailable library label must not interrupt rendered frames.
    }
  }

  void _retryStage() {
    setState(() => _stageError = null);
    _stageKey.currentState?.retry();
  }

  @override
  Widget build(BuildContext context) {
    final AppPalette palette = appPaletteOf(context);
    return Scaffold(
      body: SafeArea(
        child: LayoutBuilder(
          builder: (BuildContext context, BoxConstraints limits) {
            final bool wide = Breakpoints.sizeClassOf(limits.maxWidth)
                .hasSideChat;
            final bool veryShort = limits.maxHeight < 375;
            final double inset = wide ? Space.s4 : Space.s2;
            return Padding(
              padding: EdgeInsets.all(inset),
              child: Column(
                children: <Widget>[
                  _header(context),
                  if (_startupError != null || _client.errorText != null)
                    _problem(context, (_startupError ?? _client.errorText)!),
                  const SizedBox(height: Space.s2),
                  Expanded(
                    child: Flex(
                      direction: wide ? Axis.horizontal : Axis.vertical,
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: <Widget>[
                        Expanded(
                          flex: wide ? 57 : (veryShort ? 2 : 4),
                          child: _stage(context, palette, tight: !wide),
                        ),
                        const SizedBox(width: Space.s3, height: Space.s2),
                        Expanded(
                          flex: wide ? 43 : (veryShort ? 3 : 4),
                          child: _panel(
                            palette,
                            Column(
                              crossAxisAlignment: CrossAxisAlignment.stretch,
                              children: <Widget>[
                                if (wide)
                                  Padding(
                                    padding: const EdgeInsets.fromLTRB(
                                      Space.s4,
                                      Space.s4,
                                      Space.s4,
                                      Space.s2,
                                    ),
                                    child: Text(
                                      '对话记录',
                                      style: Theme.of(context)
                                          .textTheme
                                          .titleMedium,
                                    ),
                                  ),
                                Expanded(child: _transcript(context, palette)),
                                _composerRow(context),
                              ],
                            ),
                          ),
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            );
          },
        ),
      ),
    );
  }

  Widget _header(BuildContext context) => Row(
    children: <Widget>[
      const Icon(Icons.graphic_eq_rounded),
      const SizedBox(width: Space.s2),
      Text('会话', style: Theme.of(context).textTheme.titleLarge),
      const SizedBox(width: Space.s2),
      Expanded(
        child: Text(
          _client.connected ? '已连接' : '连接中',
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: Theme.of(context).textTheme.bodySmall,
        ),
      ),
      IconButton(
        tooltip: '皮套库',
        onPressed: _client.connected ? _openModels : null,
        icon: const Icon(Icons.face_retouching_natural_outlined),
      ),
      IconButton(
        tooltip: '设置',
        onPressed: _openSettings,
        icon: const Icon(Icons.settings_outlined),
      ),
    ],
  );

  Widget _problem(BuildContext context, String message) => Row(
    children: <Widget>[
      Expanded(
        child: Text(
          message,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: Theme.of(context).textTheme.bodySmall
              ?.copyWith(color: Theme.of(context).colorScheme.error),
        ),
      ),
      if (_startupError != null || !_client.connected && widget.connect != null)
        TextButton(
          onPressed: _connecting ? null : _connect,
          child: const Text('重试'),
        ),
      IconButton(
        tooltip: '错误详情',
        onPressed: () => showDialog<void>(
          context: context,
          builder: (BuildContext context) => AlertDialog(
            title: const Text('连接与对话详情'),
            content: SingleChildScrollView(child: SelectableText(message)),
            actions: <Widget>[
              TextButton(
                onPressed: () => Navigator.pop(context),
                child: const Text('关闭'),
              ),
            ],
          ),
        ),
        icon: const Icon(Icons.info_outline),
      ),
    ],
  );

  Widget _panel(AppPalette palette, Widget child) => ClipRRect(
    borderRadius: BorderRadius.circular(AppRadius.lg),
    child: ColoredBox(color: palette.surfaceAlt, child: child),
  );

  Widget _stage(
    BuildContext context,
    AppPalette palette, {
    required bool tight,
  }) {
    final TextTheme text = Theme.of(context).textTheme;
    final String? notice = _stageError ?? _stageNotice;
    return _panel(
      palette,
      Stack(
        fit: StackFit.expand,
        children: <Widget>[
          if (widget.connect != null)
            Live2DStage(
              key: _stageKey,
              desktopPort: _client.port,
              onStageNotice: _setNotice,
              onError: (String error) {
                if (mounted && _stageError != error) {
                  setState(() => _stageError = error);
                }
              },
              onReady: () {
                if (mounted && _stageError != null) {
                  setState(() => _stageError = null);
                }
              },
              onModelLoaded: (event) =>
                  unawaited(_showLoadedModel(event.modelId)),
            ),
          if (!tight || notice != null || _modelName != null)
            Positioned(
              left: Space.s2,
              right: Space.s2,
              top: Space.s2,
              child: Align(
                alignment: Alignment.topLeft,
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    color: palette.raised,
                    borderRadius: BorderRadius.circular(AppRadius.sm),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: Space.s3,
                      vertical: Space.s1,
                    ),
                    child: Text(
                      _modelName?.isNotEmpty == true
                          ? _modelName!
                          : 'Live2D 舞台',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: text.bodySmall,
                    ),
                  ),
                ),
              ),
            ),
          if (notice != null && (notice != _stageNotice || _client.connected))
            Positioned.fill(
              child: Center(
                child: SingleChildScrollView(
                  padding: const EdgeInsets.all(Space.s2),
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      color: palette.raised,
                      borderRadius: BorderRadius.circular(AppRadius.md),
                    ),
                    child: Padding(
                      padding: const EdgeInsets.all(Space.s2),
                      child: Column(
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          Text(
                            notice,
                            textAlign: TextAlign.center,
                            style: text.bodySmall,
                          ),
                          TextButton(
                            onPressed: _stageError != null
                                ? _retryStage
                                : _openModels,
                            child: Text(_stageError != null ? '重试舞台' : '打开皮套库'),
                          ),
                        ],
                      ),
                    ),
                  ),
                ),
              ),
            ),
        ],
      ),
    );
  }

  Widget _transcript(BuildContext context, AppPalette palette) {
    final TextTheme text = Theme.of(context).textTheme;
    return SelectionArea(
      child: ListView(
        controller: _scroll,
        padding: const EdgeInsets.symmetric(
          horizontal: Space.s3,
          vertical: Space.s2,
        ),
        children: <Widget>[
          if (_client.lines.isEmpty)
            Padding(
              padding: const EdgeInsets.all(Space.s2),
              child: Text('输入一句话开始对话。', style: text.bodyMedium),
            ),
          for (final ChatLine line in _client.lines)
            _bubble(context, palette, line),
          if (_client.assistant.isNotEmpty)
            _bubble(
              context,
              palette,
              ChatLine(
                role: 'assistant',
                text: _client.assistant + (_client.incomplete ? '（未收尾）' : ''),
              ),
            )
          else if (_client.busy)
            Padding(
              padding: const EdgeInsets.all(Space.s2),
              child: Text('正在回复…', style: text.bodySmall),
            ),
        ],
      ),
    );
  }

  Widget _bubble(BuildContext context, AppPalette palette, ChatLine line) {
    final bool user = line.role == 'user';
    final TextTheme text = Theme.of(context).textTheme;
    return Align(
      alignment: user ? Alignment.centerRight : Alignment.centerLeft,
      child: Container(
        constraints: const BoxConstraints(maxWidth: 420),
        margin: const EdgeInsets.only(bottom: Space.s2),
        padding: const EdgeInsets.symmetric(
          horizontal: Space.s3,
          vertical: Space.s2,
        ),
        decoration: BoxDecoration(
          color: user ? palette.accent : palette.raised,
          borderRadius: BorderRadius.circular(AppRadius.md),
        ),
        child: Text(
          line.text,
          style: text.bodyMedium?.copyWith(
            color: user ? palette.onAccent : palette.ink,
          ),
        ),
      ),
    );
  }

  Widget _composerRow(BuildContext context) => Padding(
    padding: const EdgeInsets.all(Space.s2),
    child: Row(
      children: <Widget>[
        Expanded(
          child: TextField(
            focusNode: _composer,
            controller: _input,
            textInputAction: TextInputAction.send,
            onSubmitted: (_) => _send(),
            decoration: const InputDecoration(
              hintText: '输入一句话，回车发送',
              isDense: true,
            ),
          ),
        ),
        const SizedBox(width: Space.s2),
        if (_submitting && !_requestPending)
          FilledButton(
            onPressed: _stopping || !_client.busy ? null : _stop,
            child: const Text('停止'),
          )
        else
          FilledButton(
            onPressed: _client.connected && !_submitting ? _send : null,
            child: const Text('发送'),
          ),
      ],
    ),
  );
}
