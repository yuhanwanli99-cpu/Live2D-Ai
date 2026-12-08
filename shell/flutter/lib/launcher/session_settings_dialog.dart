import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../api/env_api.dart';
import '../api/settings_models.dart';
import '../design/tokens.dart';
import '../settings/director_motion_draft.dart';
import '../settings/sections/director_section.dart';
import '../settings/sections/env_key_field.dart';
import '../ui/inline_notice.dart';
import '../ui/section_header.dart';
import 'session_client.dart';
import 'session_settings_probe.dart';

class SessionSettingsDialog extends StatefulWidget {
  const SessionSettingsDialog({required this.controller, super.key});

  final SessionController controller;

  @override
  State<SessionSettingsDialog> createState() => _SessionSettingsDialogState();
}

class _SessionSettingsDialogState extends State<SessionSettingsDialog> {
  late final TextEditingController _llmBase;
  late final TextEditingController _llmModel;
  late final TextEditingController _ttsBase;
  late final TextEditingController _ttsVoice;
  final TextEditingController _prompt = TextEditingController();
  final TextEditingController _historyLimit = TextEditingController();
  bool _showReasoning = false;
  final DirectorMotionDraft _motion = DirectorMotionDraft();

  late String _provider;
  SettingsView? _saved;
  EnvStatus? _credentials;
  bool _saving = false;
  bool _loading = false;
  bool _directorReady = false;
  String? _saveError;
  String? _loadError;
  String? _credentialsError;
  String? _directorError;

  bool get _editable =>
      widget.controller.connected && _saved != null && !_saving;

  @override
  void initState() {
    super.initState();
    final SessionSettings initial = widget.controller.settings;
    _llmBase = TextEditingController(text: initial.llmBaseUrl);
    _llmModel = TextEditingController(text: initial.llmModel);
    _ttsBase = TextEditingController(text: initial.ttsBaseUrl);
    _ttsVoice = TextEditingController(text: initial.ttsVoice);
    _provider = _readProvider(initial.ttsProvider);
    if (widget.controller.connected) {
      _loading = true;
      unawaited(_loadSettings());
      unawaited(_loadCredentials());
      unawaited(_loadDirector());
    }
  }

  static String _readProvider(String? provider) =>
      provider == kTtsProviderDeepSeek
      ? kTtsProviderDeepSeek
      : kTtsProviderOpenAi;

  Future<void> _loadSettings() async {
    try {
      final SettingsView next = await widget.controller.settingsApi
          .fetchSettings();
      if (!mounted) return;
      setState(() {
        _saved = next;
        _llmBase.text = next.llm.baseUrl;
        _llmModel.text = next.llm.model;
        _ttsBase.text = next.tts.baseUrl;
        _ttsVoice.text = next.tts.voice;
        _provider = _readProvider(next.tts.provider);
        _prompt.text = next.persona.systemPrompt;
        _historyLimit.text = next.persona.maxHistoryPairs.toString();
        _showReasoning = next.llm.showReasoning;
        _loadError = null;
        _loading = false;
      });
    } catch (error) {
      if (mounted) {
        setState(() {
          _loadError = '未能读取已保存设置。';
          _loading = false;
        });
      }
    }
  }

  Future<void> _loadDirector() async {
    try {
      final Map<String, Object?> config = await widget.controller.modsApi
          .config('director');
      if (!mounted) return;
      setState(() {
        _motion.adoptSaved(config);
        _directorReady = true;
        _directorError = null;
      });
    } catch (_) {
      if (mounted) setState(() => _directorError = '未能读取表演偏好。');
    }
  }

  Future<void> _loadCredentials() async {
    try {
      final EnvStatus next = await widget.controller.credentials.list();
      if (mounted) {
        setState(() {
          _credentials = next;
          _credentialsError = null;
        });
      }
    } catch (_) {
      if (mounted) setState(() => _credentialsError = '无法读取凭据状态。');
    }
  }

  Future<EnvWriteResult> _saveCredential(String key, String value) async {
    final EnvWriteResult result = await widget.controller.credentials.write(
      key,
      value,
    );
    await _loadCredentials();
    return result;
  }

  Tri<T>? _changed<T>(T value, T saved) =>
      value == saved ? null : Tri.set(value);

  SettingsPatch _draftPatch(SettingsView saved, int historyLimit) {
    final String voice =
        _provider == kTtsProviderDeepSeek &&
            !kDeepSeekVoices.contains(_ttsVoice.text)
        ? kDeepSeekDefaultVoice
        : _ttsVoice.text.trim();
    return SettingsPatch(
      llm: LlmSettingsPatch(
        baseUrl: _changed(_llmBase.text.trim(), saved.llm.baseUrl),
        model: _changed(_llmModel.text.trim(), saved.llm.model),
        showReasoning: _changed(_showReasoning, saved.llm.showReasoning),
      ),
      tts: TtsSettingsPatch(
        provider: _provider == saved.tts.provider ? null : _provider,
        baseUrl: _provider == kTtsProviderOpenAi
            ? _changed(_ttsBase.text.trim(), saved.tts.baseUrl)
            : null,
        voice: _changed(voice, saved.tts.voice),
      ),
      persona: PersonaSettingsPatch(
        systemPrompt: _changed(_prompt.text, saved.persona.systemPrompt),
        maxHistoryPairs: _changed(historyLimit, saved.persona.maxHistoryPairs),
      ),
    );
  }

  Future<void> _save() async {
    final SettingsView? saved = _saved;
    final int? historyLimit = int.tryParse(_historyLimit.text.trim());
    if (saved == null || !_editable) return;
    if (historyLimit == null || historyLimit < 0 || historyLimit > 200) {
      setState(() => _saveError = '上下文轮数需为 0 到 200 的整数。');
      return;
    }
    setState(() {
      _saving = true;
      _saveError = null;
    });
    String? applyNotice;
    try {
      final SettingsPatch patch = _draftPatch(saved, historyLimit);
      if (!patch.isEmpty) {
        final SettingsPatchResult result = await widget.controller.settingsApi
            .patchSettings(patch);
        if (!mounted) return;
        _saved = result.settings;
        if (result.persisted) {
          applyNotice = switch (result.applyStatus) {
            ApplyStatus.applied => null,
            ApplyStatus.queued => '已保存，正在等待当前对话结束后重载。',
            ApplyStatus.restartRequired => '已保存，重启宿主后生效。',
            ApplyStatus.reloadFailed => '已保存，热重载失败。宿主还在使用旧设置。',
            ApplyStatus.noSupervisor ||
            ApplyStatus.unknown => '已保存，暂未确认宿主是否已应用设置。',
          };
        }
        unawaited(widget.controller.loadSettings());
      }
      if (_motion.dirty) {
        final result = await widget.controller.modsApi.setConfig(
          'director',
          _motion.payload(),
        );
        if (!result.ok) throw StateError('表演偏好保存失败。');
        if (!mounted) return;
        _motion.markSaved();
      }
      if (!mounted) return;
      if (applyNotice == null) {
        Navigator.pop(context);
      } else {
        setState(() => _saveError = applyNotice);
      }
    } catch (error) {
      if (mounted) setState(() => _saveError = '$error');
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  @override
  void dispose() {
    _llmBase.dispose();
    _llmModel.dispose();
    _ttsBase.dispose();
    _ttsVoice.dispose();
    _prompt.dispose();
    _historyLimit.dispose();
    _motion.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => DefaultTabController(
    length: 3,
    child: AlertDialog(
      title: const Text('会话设置'),
      content: SizedBox(
        width: 576,
        height: 468,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            const TabBar(
              isScrollable: true,
              tabAlignment: TabAlignment.start,
              tabs: <Widget>[
                Tab(text: '服务'),
                Tab(text: '对话'),
                Tab(text: '表演'),
              ],
            ),
            if (_loading) const LinearProgressIndicator(),
            Expanded(
              child: TabBarView(
                children: <Widget>[
                  _settingsPage(_services()),
                  _settingsPage(_personality()),
                  _settingsPage(_performance()),
                ],
              ),
            ),
            if (_saveError case final String error)
              Semantics(
                liveRegion: true,
                child: Text(
                  error,
                  style: Theme.of(context).textTheme.bodySmall
                      ?.copyWith(color: Theme.of(context).colorScheme.error),
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
          ],
        ),
      ),
      actions: <Widget>[
        TextButton(
          onPressed: _saving ? null : () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: _editable ? _save : null,
          child: Text(_saving ? '保存中' : '保存'),
        ),
      ],
    ),
  );

  Widget _settingsPage(List<Widget> fields) => SingleChildScrollView(
    padding: const EdgeInsets.fromLTRB(Space.s1, Space.s4, Space.s2, Space.s2),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: fields,
    ),
  );

  List<Widget> _services() {
    final EnvKey? llm = _credentials?.forSection('llm');
    final EnvKey? tts = _credentials?.forSection('tts');
    return <Widget>[
      if (_loadError case final String error)
        InlineNotice(
          message: error,
          actions: <NoticeAction>[
            NoticeAction(
              label: '重试',
              onPressed: () {
                setState(() {
                  _loading = true;
                  _loadError = null;
                });
                unawaited(_loadSettings());
              },
            ),
          ],
        ),
      const SectionHeader(title: '对话服务'),
      const InlineNotice(
        message: '连接测试使用已保存的服务和凭据。修改后请先保存，再回来测试。',
        severity: NoticeSeverity.info,
        dense: true,
      ),
      _field(_llmBase, 'LLM base_url'),
      _field(_llmModel, 'LLM 模型'),
      SessionSettingsProbe(
        label: '测试对话连接',
        enabled: _editable,
        run: widget.controller.settingsApi.testLlm,
      ),
      const SizedBox(height: Space.s4),
      const SectionHeader(title: '语音合成'),
      DropdownButtonFormField<String>(
        key: ValueKey<String>(_readProvider(_saved?.tts.provider)),
        initialValue: _provider,
        isExpanded: true,
        decoration: const InputDecoration(labelText: '语音服务'),
        items: const <DropdownMenuItem<String>>[
          DropdownMenuItem(
            value: kTtsProviderDeepSeek,
            child: Text('DeepSeek'),
          ),
          DropdownMenuItem(value: kTtsProviderOpenAi, child: Text('OpenAI 兼容')),
        ],
        onChanged: !_editable
            ? null
            : (String? next) {
                if (next == null) return;
                setState(() {
                  _provider = next;
                  if (next == kTtsProviderDeepSeek &&
                      !kDeepSeekVoices.contains(_ttsVoice.text)) {
                    _ttsVoice.text = kDeepSeekDefaultVoice;
                  }
                });
              },
      ),
      const SizedBox(height: Space.s2),
      if (_provider == kTtsProviderDeepSeek)
        DropdownButtonFormField<String>(
          key: ValueKey<String>('voice:${_saved?.tts.voice ?? ''}'),
          initialValue: kDeepSeekVoices.contains(_ttsVoice.text)
              ? _ttsVoice.text
              : kDeepSeekDefaultVoice,
          decoration: const InputDecoration(labelText: 'TTS 音色'),
          items: <DropdownMenuItem<String>>[
            for (final String voice in kDeepSeekVoices)
              DropdownMenuItem(value: voice, child: Text(voice)),
          ],
          onChanged: !_editable
              ? null
              : (String? voice) {
                  if (voice != null) _ttsVoice.text = voice;
                },
        )
      else ...<Widget>[
        _field(_ttsBase, 'TTS base_url'),
        _field(_ttsVoice, 'TTS 音色'),
      ],
      SessionSettingsProbe(
        label: '测试语音连接',
        enabled: _editable,
        run: widget.controller.settingsApi.testTts,
      ),
      if (llm != null || tts != null) ...<Widget>[
        const SizedBox(height: Space.s4),
        const SectionHeader(title: '服务凭据'),
        if (llm != null)
          EnvKeyField(
            sectionLabel: tts?.key == llm.key ? '对话与语音' : '对话模型',
            status: llm,
            onSave: _saving ? null : _saveCredential,
          ),
        if (tts != null && tts.key != llm?.key)
          EnvKeyField(
            sectionLabel: '语音合成',
            status: tts,
            onSave: _saving ? null : _saveCredential,
          ),
      ],
      if (_credentialsError case final String problem)
        InlineNotice(
          message: problem,
          actions: <NoticeAction>[
            NoticeAction(
              label: '重试',
              onPressed: () => unawaited(_loadCredentials()),
            ),
          ],
        ),
    ];
  }

  List<Widget> _personality() => <Widget>[
    const SectionHeader(title: '模型对话'),
    TextField(
      controller: _prompt,
      enabled: _editable,
      minLines: 3,
      maxLines: 7,
      decoration: const InputDecoration(
        labelText: '系统提示词',
        alignLabelWithHint: true,
      ),
    ),
    const SizedBox(height: Space.s3),
    TextField(
      controller: _historyLimit,
      enabled: _editable,
      inputFormatters: <TextInputFormatter>[
        FilteringTextInputFormatter.digitsOnly,
      ],
      keyboardType: TextInputType.number,
      decoration: const InputDecoration(
        labelText: '上下文轮数',
        helperText: '0 到 200。0 表示回复不引用之前的对话。',
      ),
    ),
    SwitchListTile(
      contentPadding: EdgeInsets.zero,
      title: const Text('显示模型思考'),
      subtitle: const Text('模型提供推理内容时，在对话中显示。'),
      value: _showReasoning,
      onChanged: _editable
          ? (bool value) => setState(() => _showReasoning = value)
          : null,
    ),
  ];

  List<Widget> _performance() => <Widget>[
    if (_directorError case final String error)
      InlineNotice(
        message: error,
        actions: <NoticeAction>[
          NoticeAction(
            label: '重试',
            onPressed: () => unawaited(_loadDirector()),
          ),
        ],
      ),
    DirectorSection(
      motion: DirectorMotionWiring(
        bias: _motion.bias,
        rate: _motion.rate,
        onBiasChanged: _editable && _directorReady
            ? (String value) => setState(() => _motion.selectBias(value))
            : null,
        onRateChanged: _editable && _directorReady
            ? (String value) => setState(() => _motion.selectRate(value))
            : null,
      ),
    ),
  ];

  Widget _field(TextEditingController controller, String label) => Padding(
    padding: const EdgeInsets.only(bottom: Space.s2),
    child: TextField(
      controller: controller,
      enabled: _editable,
      decoration: InputDecoration(labelText: label),
    ),
  );
}
