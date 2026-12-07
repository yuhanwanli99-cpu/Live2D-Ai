import 'dart:async';

import 'package:flutter/material.dart';

import '../api/env_api.dart';
import '../api/settings_models.dart';
import '../design/tokens.dart';
import '../settings/sections/env_key_field.dart';
import 'session_client.dart';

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
  late String _provider;
  EnvStatus? _credentials;
  bool _saving = false;
  String? _error;
  String? _credentialsError;

  @override
  void initState() {
    super.initState();
    final SessionSettings initial = widget.controller.settings;
    _llmBase = TextEditingController(text: initial.llmBaseUrl);
    _llmModel = TextEditingController(text: initial.llmModel);
    _ttsBase = TextEditingController(text: initial.ttsBaseUrl);
    _ttsVoice = TextEditingController(text: initial.ttsVoice);
    _provider = initial.ttsProvider == kTtsProviderDeepSeek
        ? kTtsProviderDeepSeek
        : kTtsProviderOpenAi;
    if (widget.controller.connected) unawaited(_loadCredentials());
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
      if (mounted) setState(() => _credentialsError = '无法读取凭据状态');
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

  Future<void> _save() async {
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      await widget.controller.saveSettings(
        widget.controller.settings.copyWith(
          llmBaseUrl: _llmBase.text.trim(),
          llmModel: _llmModel.text.trim(),
          ttsBaseUrl: _ttsBase.text.trim(),
          ttsVoice: _ttsVoice.text.trim(),
          ttsProvider: _provider,
        ),
      );
      if (mounted) Navigator.pop(context);
    } catch (error) {
      if (mounted) setState(() => _error = '$error');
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
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final EnvKey? llm = _credentials?.forSection('llm');
    final EnvKey? tts = _credentials?.forSection('tts');
    final TextTheme text = Theme.of(context).textTheme;
    final ColorScheme colors = Theme.of(context).colorScheme;
    return AlertDialog(
      title: const Text('会话设置'),
      content: SizedBox(
        width: 520,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Text('对话服务', style: text.titleMedium),
              const SizedBox(height: Space.s2),
              _field(_llmBase, 'LLM base_url'),
              _field(_llmModel, 'LLM 模型'),
              const SizedBox(height: Space.s3),
              Text('语音合成', style: text.titleMedium),
              const SizedBox(height: Space.s2),
              DropdownButtonFormField<String>(
                initialValue: _provider,
                isExpanded: true,
                decoration: const InputDecoration(labelText: '语音服务'),
                items: const <DropdownMenuItem<String>>[
                  DropdownMenuItem(
                    value: kTtsProviderDeepSeek,
                    child: Text('DeepSeek'),
                  ),
                  DropdownMenuItem(
                    value: kTtsProviderOpenAi,
                    child: Text('OpenAI 兼容'),
                  ),
                ],
                onChanged: _saving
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
                  key: const ValueKey<String>(kTtsProviderDeepSeek),
                  initialValue: kDeepSeekVoices.contains(_ttsVoice.text)
                      ? _ttsVoice.text
                      : kDeepSeekDefaultVoice,
                  decoration: const InputDecoration(labelText: 'TTS 音色'),
                  items: <DropdownMenuItem<String>>[
                    for (final String voice in kDeepSeekVoices)
                      DropdownMenuItem(value: voice, child: Text(voice)),
                  ],
                  onChanged: _saving
                      ? null
                      : (String? voice) {
                          if (voice != null) _ttsVoice.text = voice;
                        },
                )
              else ...<Widget>[
                _field(_ttsBase, 'TTS base_url'),
                _field(_ttsVoice, 'TTS 音色'),
              ],
              if (llm != null || tts != null) ...<Widget>[
                const SizedBox(height: Space.s3),
                Text('服务凭据', style: text.titleMedium),
                const SizedBox(height: Space.s2),
                if (llm != null)
                  EnvKeyField(
                    sectionLabel: tts?.key == llm.key ? '对话与语音' : '对话模型',
                    status: llm,
                    onSave: _saveCredential,
                  ),
                if (tts != null && tts.key != llm?.key)
                  EnvKeyField(
                    sectionLabel: '语音合成',
                    status: tts,
                    onSave: _saveCredential,
                  ),
              ],
              if (_credentialsError case final String problem)
                TextButton(
                  onPressed: _loadCredentials,
                  child: Text('$problem，重试'),
                ),
              if (_error case final String error)
                SelectableText(
                  error,
                  style: text.bodySmall?.copyWith(color: colors.error),
                ),
            ],
          ),
        ),
      ),
      actions: <Widget>[
        TextButton(
          onPressed: _saving ? null : () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: _saving || !widget.controller.connected ? null : _save,
          child: Text(_saving ? '保存中' : '保存'),
        ),
      ],
    );
  }

  Widget _field(TextEditingController controller, String label) => Padding(
    padding: const EdgeInsets.only(bottom: Space.s2),
    child: TextField(
      controller: controller,
      enabled: !_saving,
      decoration: InputDecoration(labelText: label),
    ),
  );
}
