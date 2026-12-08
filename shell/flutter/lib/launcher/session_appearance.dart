import 'dart:convert';
import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';

import '../design/background_item.dart';
import '../design/theme_id.dart';
import '../design/tokens.dart';
import '../settings/display_prefs.dart';
import '../ui/theme.dart';
import '../ui/theme_picker.dart';

enum StageBackdrop {
  glow('光晕', BackgroundPatternId.glow),
  gradient('渐变', BackgroundPatternId.gradient),
  grid('网格', BackgroundPatternId.grid),
  solid('纯色', null);

  const StageBackdrop(this.label, this.pattern);
  final String label;
  final int? pattern;
}

class SessionAppearance {
  const SessionAppearance({
    this.theme = AppThemeId.blue,
    this.backdrop = StageBackdrop.glow,
    this.imagePath,
    this.imageOpacity = 0.72,
    this.showFps = true,
  });

  final AppThemeId theme;
  final StageBackdrop backdrop;
  final String? imagePath;
  final double imageOpacity;
  final bool showFps;
}

class SessionAppearanceStore {
  SessionAppearanceStore(String configDir)
    : file = File('$configDir/home/native-appearance.json');

  final File file;

  SessionAppearance load() {
    try {
      final Object? raw = jsonDecode(file.readAsStringSync());
      if (raw is! Map) return const SessionAppearance();
      final Object? opacity = raw['opacity'];
      final Object? pattern = raw['backdrop'];
      final Object? image = raw['image'];
      return SessionAppearance(
        theme: AppThemeId.fromWire(raw['theme'] ?? AppThemeId.blue.wire),
        backdrop: StageBackdrop.values.firstWhere(
          (StageBackdrop mode) => mode.name == pattern,
          orElse: () => StageBackdrop.glow,
        ),
        imagePath: image is String && image.isNotEmpty ? image : null,
        imageOpacity: opacity is num && opacity.isFinite
            ? opacity.toDouble().clamp(0.0, 1.0)
            : const SessionAppearance().imageOpacity,
        showFps: raw['fps'] != false,
      );
    } on FileSystemException {
      return const SessionAppearance();
    } on FormatException {
      return const SessionAppearance();
    }
  }

  Future<void> save(SessionAppearance appearance) async {
    await file.parent.create(recursive: true);
    final File pending = File('${file.path}.$pid.tmp');
    await pending.writeAsString(
      jsonEncode(<String, Object?>{
        'theme': appearance.theme.wire,
        'backdrop': appearance.backdrop.name,
        'image': appearance.imagePath,
        'opacity': appearance.imageOpacity,
        'fps': appearance.showFps,
      }),
      flush: true,
    );
    await pending.rename(file.path);
  }
}

class SessionAppearanceDialog extends StatefulWidget {
  const SessionAppearanceDialog({
    required this.initial,
    required this.onSave,
    super.key,
  });

  final SessionAppearance initial;
  final Future<void> Function(SessionAppearance) onSave;

  @override
  State<SessionAppearanceDialog> createState() =>
      _SessionAppearanceDialogState();
}

class _SessionAppearanceDialogState extends State<SessionAppearanceDialog> {
  late AppThemeId _theme = widget.initial.theme;
  late StageBackdrop _backdrop = widget.initial.backdrop;
  late String? _imagePath = widget.initial.imagePath;
  late double _opacity = widget.initial.imageOpacity;
  late bool _showFps = widget.initial.showFps;
  bool _saving = false;
  String? _error;

  Future<void> _chooseImage() async {
    try {
      final XFile? file = await openFile(
        acceptedTypeGroups: const <XTypeGroup>[
          XTypeGroup(
            label: '背景图片',
            extensions: <String>['png', 'jpg', 'jpeg', 'webp'],
          ),
        ],
      );
      if (file == null || !mounted) return;
      if (await file.length() > kBackgroundImageMaxBytes) {
        throw const FormatException('图片超出当前大小限制');
      }
      if (!mounted) return;
      setState(() {
        _imagePath = file.path;
        _error = null;
      });
    } catch (error) {
      if (mounted) setState(() => _error = '$error');
    }
  }

  Future<void> _save() async {
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      await widget.onSave(
        SessionAppearance(
          theme: _theme,
          backdrop: _backdrop,
          imagePath: _imagePath,
          imageOpacity: _opacity,
          showFps: _showFps,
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
  Widget build(BuildContext context) {
    final TextTheme text = Theme.of(context).textTheme;
    final AppPalette palette = appPaletteOf(context);
    return AlertDialog(
      title: const Text('舞台外观'),
      content: SizedBox(
        width: 560,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              ThemePickerField(
                value: _theme,
                onChanged: (AppThemeId theme) {
                  if (!_saving) setState(() => _theme = theme);
                },
              ),
              Text('背景', style: text.titleSmall),
              const SizedBox(height: Space.s2),
              Wrap(
                spacing: Space.s2,
                runSpacing: Space.s2,
                children: <Widget>[
                  for (final StageBackdrop mode in StageBackdrop.values)
                    ChoiceChip(
                      label: Text(mode.label),
                      selected: _backdrop == mode && _imagePath == null,
                      onSelected: _saving
                          ? null
                          : (_) => setState(() {
                              _backdrop = mode;
                              _imagePath = null;
                            }),
                    ),
                  TextButton.icon(
                    onPressed: _saving ? null : _chooseImage,
                    icon: const Icon(Icons.image_outlined),
                    label: const Text('本地图片'),
                  ),
                ],
              ),
              if (_imagePath case final String path) ...<Widget>[
                Text(
                  path.split(RegExp(r'[/\\]')).last,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
                Row(
                  children: <Widget>[
                    const Text('不透明度'),
                    Expanded(
                      child: Slider(
                        value: _opacity,
                        onChanged: _saving
                            ? null
                            : (double value) =>
                                  setState(() => _opacity = value),
                      ),
                    ),
                  ],
                ),
              ],
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                title: const Text('显示呈现帧率'),
                value: _showFps,
                onChanged: _saving
                    ? null
                    : (bool value) => setState(() => _showFps = value),
              ),
              if (_error case final String error)
                Text(
                  error,
                  style: text.bodySmall?.copyWith(color: palette.danger),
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
          onPressed: _saving ? null : _save,
          child: Text(_saving ? '保存中' : '保存外观'),
        ),
      ],
    );
  }
}
