import 'dart:async';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../api/models_api.dart';
import '../app/app_shortcuts.dart';
import '../design/breakpoints.dart';
import '../design/tokens.dart';
import '../live2d/live2d_stage.dart';
import '../ui/session_sheet.dart';
import '../ui/theme.dart';
import 'session_appearance.dart';
import 'session_audio_controls.dart';
import 'session_chat_panel.dart';
import 'session_client.dart';
import 'session_models_dialog.dart';
import 'session_settings_dialog.dart';
import 'session_stage.dart';

class SessionApp extends StatefulWidget {
  const SessionApp({
    required this.controller,
    this.connect,
    this.appearanceStore,
    super.key,
  });

  final SessionController controller;
  final Future<void> Function()? connect;
  final SessionAppearanceStore? appearanceStore;

  @override
  State<SessionApp> createState() => _SessionAppState();
}

class _SessionAppState extends State<SessionApp> {
  late SessionAppearance _appearance =
      widget.appearanceStore?.load() ?? const SessionAppearance();

  Future<void> _saveAppearance(SessionAppearance next) async {
    await widget.appearanceStore?.save(next);
    if (mounted) setState(() => _appearance = next);
  }

  @override
  Widget build(BuildContext context) => MaterialApp(
    title: 'Live2D-Ai 会话',
    debugShowCheckedModeBanner: false,
    theme: buildAppTheme(_appearance.theme),
    home: SessionBody(
      controller: widget.controller,
      connect: widget.connect,
      appearance: _appearance,
      onSaveAppearance: _saveAppearance,
    ),
  );
}

class SessionBody extends StatefulWidget {
  const SessionBody({
    required this.controller,
    this.connect,
    this.appearance = const SessionAppearance(),
    this.onSaveAppearance,
    super.key,
  });

  final SessionController controller;
  final Future<void> Function()? connect;

  final SessionAppearance appearance;
  final Future<void> Function(SessionAppearance)? onSaveAppearance;

  @override
  State<SessionBody> createState() => _SessionBodyState();
}

class _SessionBodyState extends State<SessionBody> {
  final TextEditingController _input = TextEditingController();
  final ScrollController _scroll = ScrollController();
  final FocusNode _composer = FocusNode();
  final ValueNotifier<int?> _fps = ValueNotifier<int?>(null);
  final ValueNotifier<int> _historyChanges = ValueNotifier<int>(0);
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
  String? _visibleSession;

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
    _historyChanges.dispose();
    _fps.dispose();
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
    _historyChanges.value++;
    final bool switched = _visibleSession != _client.sessions.activeId;
    _visibleSession = _client.sessions.activeId;
    final bool follow =
        switched ||
        !_scroll.hasClients ||
        _scroll.position.extentAfter < Space.s8;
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

  Future<void> _openAppearance() => showDialog<void>(
    context: context,
    builder: (BuildContext context) => SessionAppearanceDialog(
      initial: widget.appearance,
      onSave: widget.onSaveAppearance!,
    ),
  );

  Future<void> _importWebHistory(BuildContext dialogContext) async {
    final XFile? file = await openFile(
      acceptedTypeGroups: const <XTypeGroup>[
        XTypeGroup(label: 'Live2D-Ai 会话', extensions: <String>['json']),
      ],
    );
    if (file == null || !dialogContext.mounted) return;
    try {
      final int added = await _client.importWebHistory(file.path);
      if (!dialogContext.mounted || !mounted) return;
      Navigator.pop(dialogContext);
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text(added == 0 ? '文件中的会话已存在。' : '已导入 $added 个会话。')),
      );
    } catch (error) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text('$error')));
      }
    }
  }

  Future<void> _openSessions() async {
    await showDialog<void>(
      context: context,
      builder: (BuildContext dialogContext) => Dialog(
        child: SizedBox(
          width: 540,
          height: MediaQuery.sizeOf(dialogContext).height * 0.70,
          child: ListenableBuilder(
            listenable: _historyChanges,
            builder: (BuildContext context, Widget? child) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                Expanded(
                  child: SessionSheet(
                    sessions: _client.sessions.byRecency,
                    activeId: _client.sessions.activeId,
                    loadWarning: _client.historyNotice,
                    onNew: () => unawaited(_client.createSession()),
                    onSelect: (String id) =>
                        unawaited(_client.selectSession(id)),
                    onRename: (String id, String name) =>
                        unawaited(_client.renameSession(id, name)),
                    onDelete: (String id) =>
                        unawaited(_client.deleteSession(id)),
                    onClose: () => Navigator.pop(dialogContext),
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.all(Space.s2),
                  child: Wrap(
                    alignment: WrapAlignment.end,
                    spacing: Space.s2,
                    children: <Widget>[
                      TextButton(
                        onPressed: _client.busy || _client.historyUpdating
                            ? null
                            : () => unawaited(_importWebHistory(dialogContext)),
                        child: const Text('导入 Web 会话'),
                      ),
                      TextButton(
                        onPressed: _client.transcript.isEmpty
                            ? null
                            : () => Clipboard.setData(
                                ClipboardData(text: _client.transcript),
                              ),
                        child: const Text('复制本段对话'),
                      ),
                      TextButton(
                        onPressed: () => Navigator.pop(dialogContext),
                        child: const Text('关闭'),
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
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
    return CallbackShortcuts(
      bindings: <ShortcutActivator, VoidCallback>{
        ...AppShortcutCallbacks(
          isMacOS: false,
          onSend: _client.connected ? () => unawaited(_send()) : null,
          onStop: _client.busy && !_requestPending && !_stopping
              ? () => unawaited(_stop())
              : null,
          onOpenSettings: () => unawaited(_openSettings()),
        ).bindings(),
        const SingleActivator(LogicalKeyboardKey.keyL, control: true):
            _composer.requestFocus,
      },
      child: Focus(
        autofocus: true,
        child: Scaffold(
          body: SafeArea(
            child: DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topLeft,
                  end: Alignment.bottomRight,
                  colors: <Color>[palette.surfaceAlt, palette.stage],
                ),
              ),
              child: LayoutBuilder(
                builder: (BuildContext context, BoxConstraints limits) {
                  final bool wide = Breakpoints.sizeClassOf(limits.maxWidth)
                      .hasSideChat;
                  final bool veryShort = limits.maxHeight < 375;
                  return Padding(
                    padding: EdgeInsets.all(wide ? Space.s4 : Space.s2),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: <Widget>[
                        _header(context, compact: !wide),
                        if (_startupError != null || _client.errorText != null)
                          _problem(
                            context,
                            (_startupError ?? _client.errorText)!,
                          ),
                        const SizedBox(height: Space.s2),
                        Expanded(
                          child: Flex(
                            direction: wide ? Axis.horizontal : Axis.vertical,
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: <Widget>[
                              Expanded(
                                flex: wide ? 59 : (veryShort ? 2 : 4),
                                child: _stage(context),
                              ),
                              const SizedBox(width: Space.s3, height: Space.s2),
                              Expanded(
                                flex: wide ? 41 : (veryShort ? 3 : 4),
                                child: SessionChatPanel(
                                  controller: _client,
                                  scroll: _scroll,
                                  input: _input,
                                  focus: _composer,
                                  compact: !wide,
                                  sending: _submitting,
                                  canStop:
                                      _submitting &&
                                      !_requestPending &&
                                      _client.busy &&
                                      !_stopping,
                                  onSend: () => unawaited(_send()),
                                  onStop: () => unawaited(_stop()),
                                  onSessions: _submitting
                                      ? null
                                      : _openSessions,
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
          ),
        ),
      ),
    );
  }

  Widget _header(BuildContext context, {required bool compact}) {
    final AppPalette palette = appPaletteOf(context);
    final TextTheme text = Theme.of(context).textTheme;
    final String status = _client.connected ? '已连接' : '连接中';
    return Row(
      children: <Widget>[
        DecoratedBox(
          decoration: BoxDecoration(
            color: palette.accent,
            borderRadius: BorderRadius.circular(AppRadius.md),
          ),
          child: Padding(
            padding: const EdgeInsets.all(Space.s2),
            child: Icon(Icons.graphic_eq_rounded, color: palette.onAccent),
          ),
        ),
        const SizedBox(width: Space.s2),
        Text('会话', style: text.titleMedium),
        const SizedBox(width: Space.s2),
        Expanded(
          child: Text(
            status,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: text.bodySmall?.copyWith(
              color: _client.connected ? palette.success : palette.ink,
            ),
          ),
        ),
        if (compact)
          IconButton(
            tooltip: '会话列表',
            onPressed: _submitting ? null : _openSessions,
            icon: const Icon(Icons.history_rounded),
          ),
        if (!compact)
          TextButton.icon(
            onPressed: _client.connected ? _openModels : null,
            icon: const Icon(Icons.face_retouching_natural_outlined),
            label: const Text('皮套库'),
          )
        else
          IconButton(
            tooltip: '皮套库',
            onPressed: _client.connected ? _openModels : null,
            icon: const Icon(Icons.face_retouching_natural_outlined),
          ),
        if (widget.onSaveAppearance != null)
          IconButton(
            tooltip: '舞台外观',
            onPressed: _openAppearance,
            icon: const Icon(Icons.palette_outlined),
          ),
        SessionAudioControls(port: _client.port, enabled: _client.connected),
        IconButton(
          tooltip: '设置',
          onPressed: _openSettings,
          icon: const Icon(Icons.settings_outlined),
        ),
      ],
    );
  }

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

  Widget _stage(BuildContext context) {
    final AppPalette palette = appPaletteOf(context);
    final TextTheme text = Theme.of(context).textTheme;
    final String? notice = _stageError ?? _stageNotice;
    final bool hasModel = _loadedId != null && notice == null;
    return SessionStage(
      appearance: widget.appearance,
      ready: hasModel,
      label: _modelName?.isNotEmpty == true ? _modelName! : 'Live2D 舞台',
      fps: widget.appearance.showFps ? _fps : null,
      avatar: widget.connect == null
          ? const SizedBox.shrink()
          : Live2DStage(
              key: _stageKey,
              desktopPort: _client.port,
              transparentBackdrop: true,
              showFps: false,
              onFpsChanged: (int? fps) => _fps.value = fps,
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
      overlay: notice != null && (notice != _stageNotice || _client.connected)
          ? Center(
              child: SingleChildScrollView(
                padding: const EdgeInsets.all(Space.s2),
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    color: palette.raised,
                    borderRadius: BorderRadius.circular(AppRadius.lg),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.all(Space.s3),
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
            )
          : null,
    );
  }
}
