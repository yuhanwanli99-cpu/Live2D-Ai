import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:file_selector/file_selector.dart';

import '../chat/chat_session.dart';
import '../settings/display_prefs.dart';

DisplayPrefs loadDisplayPrefs(String directory) {
  final file = File('$directory/display-prefs.json');
  try {
    final raw = jsonDecode(file.readAsStringSync()) as Map<String, dynamic>;
    return DisplayPrefs.fromJson(raw);
  } catch (_) {
    return const DisplayPrefs();
  }
}

bool saveDisplayPrefs(String directory, DisplayPrefs prefs) {
  final file = File('$directory/display-prefs.json');
  final next = File('$directory/display-prefs.json.next');
  try {
    file.parent.createSync(recursive: true);
    next.writeAsStringSync(jsonEncode(prefs.toJson()), flush: true);
    next.renameSync(file.path);
    return true;
  } on FileSystemException {
    return false;
  }
}

const jsonFiles = XTypeGroup(label: 'JSON 文件', extensions: ['json']);

Future<void> downloadChatArchive(ChatSessionStore store) async {
  final location = await getSaveLocation(
    acceptedTypeGroups: [jsonFiles],
    suggestedName: 'live2d-ai-chats.json',
  );
  if (location != null) {
    await File(location.path)
        .writeAsString(jsonEncode(store.toJson()), flush: true);
  }
}

const _imageTypes = {
  'png': 'image/png',
  'jpg': 'image/jpeg',
  'jpeg': 'image/jpeg',
  'webp': 'image/webp',
  'gif': 'image/gif',
  'bmp': 'image/bmp',
  'avif': 'image/avif',
};

Future<({String? dataUrl, String? error})> pickImageDataUrl() =>
    pickFileDataUrl(_imageTypes, '图片');

Future<({String? dataUrl, String? error})> readDroppedImage(String path) async {
  try {
    final extension = path.split('.').last.toLowerCase();
    final data = await File(path)
        .openRead(0, kBackgroundImageMaxBytes + 1)
        .fold(BytesBuilder(copy: false), (all, chunk) => all..add(chunk));
    if (data.length > kBackgroundImageMaxBytes) {
      return (dataUrl: null, error: '图片超过 24 MB，原背景已保留。');
    }
    final bytes = data.takeBytes();
    final codec = await ui.instantiateImageCodec(
      bytes,
      targetWidth: 1,
      targetHeight: 1,
    );
    try {
      (await codec.getNextFrame()).image.dispose();
    } finally {
      codec.dispose();
    }
    return (
      dataUrl: 'data:${_imageTypes[extension]};base64,${base64Encode(bytes)}',
      error: null,
    );
  } catch (_) {
    return (dataUrl: null, error: '读不到图片，文件可能已损坏。原背景已保留。');
  }
}

Future<({String? dataUrl, String? error})> pickFileDataUrl(
  Map<String, String> types,
  String label,
) async {
  try {
    final file = await openFile(
      acceptedTypeGroups: [
        XTypeGroup(label: label, extensions: types.keys.toList()),
      ],
    );
    if (file == null) return (dataUrl: null, error: null);
    final mime = types[file.name.split('.').last.toLowerCase()];
    if (mime == null) return (dataUrl: null, error: '不支持这种文件格式');
    final bytes = await File(file.path)
        .openRead(0, 24 * 1024 * 1024 + 1)
        .fold(<int>[], (all, chunk) => all..addAll(chunk));
    if (bytes.isEmpty || bytes.length > 24 * 1024 * 1024) {
      return (dataUrl: null, error: '文件为空或超过 24 MB');
    }
    return (dataUrl: 'data:$mime;base64,${base64Encode(bytes)}', error: null);
  } catch (_) {
    return (dataUrl: null, error: '读不到$label，请检查文件是否还在原位置');
  }
}
