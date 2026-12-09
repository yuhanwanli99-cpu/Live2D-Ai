import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter_test/flutter_test.dart';
import 'package:live2d_ai_shell/app/desktop_file_drop.dart';
import 'package:live2d_ai_shell/app/desktop_io.dart';
import 'package:live2d_ai_shell/design/background_item.dart';
import 'package:live2d_ai_shell/settings/display_prefs.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('从中文目录找出所有模型入口，忽略其他文件', () async {
    final root = await Directory.systemTemp.createTemp('live2d-drop-');
    addTearDown(() => root.delete(recursive: true));
    final nested = await Directory('${root.path}/子文件夹').create();
    final first = await File('${root.path}/第一套.MODEL3.JSON').create();
    final second = await File('${nested.path}/第二套.model3.json').create();
    await File('${nested.path}/说明.txt').create();
    expect(
      (await desktopModelFiles(
        root.path,
        true,
      )).map((path) => File(path).uri.pathSegments.last),
      unorderedEquals([
        first.uri.pathSegments.last,
        second.uri.pathSegments.last,
      ]),
    );
    expect(await desktopModelFiles(first.path, false), [first.path]);
    expect(desktopDropKind('图片.WEBP', directory: false), DesktopDropKind.image);
    expect(
      desktopDropKind('图片.zip', directory: false),
      DesktopDropKind.unsupported,
    );
  });

  test('损坏的图片有明确错误，无法进入背景库', () async {
    final root = await Directory.systemTemp.createTemp('live2d-drop-');
    addTearDown(() => root.delete(recursive: true));
    final file = await File('${root.path}/错误.png').writeAsString('不是图片');
    final result = await readDroppedImage(file.path);
    expect(result.dataUrl, isNull);
    expect(result.error, contains('原背景已保留'));
  });

  test('横向 PNG 可以验证并保留原始图片字节', () async {
    final root = await Directory.systemTemp.createTemp('live2d-drop-');
    addTearDown(() => root.delete(recursive: true));
    final picture = ui.PictureRecorder();
    ui.Canvas(picture).drawColor(const ui.Color(0xff4285f4), ui.BlendMode.src);
    final drawing = picture.endRecording();
    final image = await drawing.toImage(32, 8);
    final raw = (await image.toByteData(format: ui.ImageByteFormat.png))!;
    image.dispose();
    drawing.dispose();
    final bytes = raw.buffer.asUint8List(raw.offsetInBytes, raw.lengthInBytes);
    final file = await File('${root.path}/横向 背景.png').writeAsBytes(bytes);
    final result = await readDroppedImage(file.path);
    expect(result.error, isNull);
    expect(result.dataUrl, 'data:image/png;base64,${base64Encode(bytes)}');
  });

  test('启动背景按图片编号保存，重排后仍指向同一张', () {
    const first = BackgroundImage(id: 'image-one', dataUrl: '');
    const second = BackgroundImage(id: 'image-two', dataUrl: '');
    final prefs = const DisplayPrefs(backgrounds: [first, second])
        .copyWith(startupBackgroundId: second.id)
        .copyWith(backgrounds: [second, first]);
    final restored = DisplayPrefs.fromJson(
      jsonDecode(jsonEncode(prefs.toJson())) as Map<String, Object?>,
    );
    expect(restored.startupBackgroundId, second.id);
    expect(restored.copyWith(backgrounds: [first]).startupBackgroundId, isNull);
  });
}
