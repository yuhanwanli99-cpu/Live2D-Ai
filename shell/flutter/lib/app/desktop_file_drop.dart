import 'dart:io';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';

import '../design/tokens.dart';

enum FileDropArea { stage, models, theme }

// Flutter's normal hit test accounts for visible pages, scrolling and modals.
Widget fileDropArea(FileDropArea area, Widget child) =>
    MetaData(metaData: area, behavior: HitTestBehavior.opaque, child: child);

enum DesktopDropKind { model, image, unsupported }

DesktopDropKind desktopDropKind(String path, {required bool directory}) {
  if (directory || path.toLowerCase().endsWith('.model3.json')) {
    return DesktopDropKind.model;
  }
  final extension = path.split('.').last.toLowerCase();
  return const {'png', 'jpg', 'jpeg', 'webp'}.contains(extension)
      ? DesktopDropKind.image
      : DesktopDropKind.unsupported;
}

Future<List<String>> desktopModelFiles(String path, bool directory) async {
  if (!directory) return [path];
  final folders = [Directory(path)];
  final models = <String>[];
  while (folders.isNotEmpty) {
    await for (final entry in folders.removeLast().list(followLinks: false)) {
      if (entry is Directory) {
        folders.add(entry);
      } else if (entry is File &&
          desktopDropKind(entry.path, directory: false) ==
              DesktopDropKind.model) {
        models.add(entry.path);
      }
    }
  }
  models.sort((a, b) => a.toLowerCase().compareTo(b.toLowerCase()));
  return models;
}

class DesktopFileDrop extends StatefulWidget {
  const DesktopFileDrop({
    super.key,
    required this.child,
    required this.onModel,
    required this.onImage,
  });

  final Widget child;
  final Future<void> Function(String path, bool directory) onModel;
  final Future<void> Function(String path) onImage;

  @override
  State<DesktopFileDrop> createState() => _DesktopFileDropState();
}

class _DesktopFileDropState extends State<DesktopFileDrop> {
  static const _channel = MethodChannel('live2d_ai/file_drop');
  List<Object?> _files = const [];
  String? _hint;
  bool _working = false;

  @override
  void initState() {
    super.initState();
    if (Platform.isWindows) _channel.setMethodCallHandler(_handle);
  }

  @override
  void dispose() {
    if (Platform.isWindows) _channel.setMethodCallHandler(null);
    super.dispose();
  }

  FileDropArea? _areaAt(Map<Object?, Object?> event) {
    final position = Offset(
      (event['x'] as num).toDouble(),
      (event['y'] as num).toDouble(),
    );
    final hit = HitTestResult();
    RendererBinding.instance.hitTestInView(
      hit,
      position,
      View.of(context).viewId,
    );
    for (final entry in hit.path) {
      final target = entry.target;
      if (target is RenderMetaData && target.metaData is FileDropArea) {
        return target.metaData as FileDropArea;
      }
    }
    return null;
  }

  void _showHint(String? hint) {
    if (_hint != hint) setState(() => _hint = hint);
  }

  Future<void> _handle(MethodCall call) async {
    if (!mounted) return;
    if (call.method == 'leave') {
      _files = const [];
      _showHint(null);
      return;
    }
    final event = call.arguments as Map<Object?, Object?>;
    if (call.method != 'move') _files = event['paths'] as List<Object?>;
    final area = _areaAt(event);
    final file = _files.length == 1
        ? _files.single as Map<Object?, Object?>
        : null;
    final path = file?['path'] as String?;
    final directory = file?['directory'] == true;
    final kind = path == null
        ? null
        : desktopDropKind(path, directory: directory);
    final message = switch ((area, kind)) {
      (null, _) => null,
      (_, _) when _working => '正在处理上一个文件',
      (_, null) => '请一次拖入一个文件或模型文件夹',
      (FileDropArea.models, DesktopDropKind.model) ||
      (FileDropArea.stage, DesktopDropKind.model) => '松手导入并切换模型',
      (FileDropArea.theme, DesktopDropKind.image) ||
      (FileDropArea.stage, DesktopDropKind.image) => '松手添加并应用背景',
      (FileDropArea.models, _) => '请拖入 .model3.json 或模型文件夹',
      (FileDropArea.theme, _) => '请拖入 PNG、JPEG 或 WebP 图片',
      (FileDropArea.stage, _) => '请拖入模型文件、模型文件夹或背景图片',
    };
    if (call.method != 'drop') {
      _showHint(message);
      return;
    }
    _files = const [];
    _showHint(null);
    if (area == null || message == null) return;
    if (_working ||
        kind == null ||
        kind == DesktopDropKind.unsupported ||
        (area == FileDropArea.theme && kind != DesktopDropKind.image) ||
        (area == FileDropArea.models && kind != DesktopDropKind.model)) {
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(message)));
      return;
    }
    _working = true;
    try {
      if (kind == DesktopDropKind.model) {
        await widget.onModel(path!, directory);
      } else {
        await widget.onImage(path!);
      }
    } finally {
      _working = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    return Stack(
      fit: StackFit.expand,
      children: [
        widget.child,
        if (_hint case final hint?)
          Positioned.fill(
            child: IgnorePointer(
              child: Align(
                alignment: Alignment.topCenter,
                child: SafeArea(
                  child: Card(
                    color: colors.primaryContainer,
                    child: Padding(
                      padding: const EdgeInsets.all(Space.s4),
                      child: Text(
                        hint,
                        style: TextStyle(color: colors.onPrimaryContainer),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
      ],
    );
  }
}
