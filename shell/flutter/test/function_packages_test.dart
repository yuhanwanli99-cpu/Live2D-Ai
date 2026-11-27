import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:live2d_ai_shell/launcher/function_packages.dart';
import 'package:live2d_ai_shell/launcher/launcher_view.dart';
import 'package:live2d_ai_shell/launcher/phase.dart';
import 'package:live2d_ai_shell/ui/theme.dart';

void main() {
  test('candidateDirs 只收含 mod.toml 的子目录，manifestId 读清单 id', () {
    final Directory root = Directory.systemTemp.createTempSync('l2d-fn-');
    addTearDown(() => root.deleteSync(recursive: true));
    final Directory pkg = Directory(
      '${root.path}${Platform.pathSeparator}mods-packages${Platform.pathSeparator}desk-pet-1.0.0',
    )..createSync(recursive: true);
    File('${pkg.path}${Platform.pathSeparator}mod.toml').writeAsStringSync(
      'schema = 2\nid = "desk-pet"\nname = "桌面透传桌宠"\nversion = "1.0.0"\n',
    );
    Directory(
      '${root.path}${Platform.pathSeparator}mods-packages${Platform.pathSeparator}empty',
    ).createSync(recursive: true);
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: MockClient((http.Request _) async => http.Response('{}', 200)),
    );
    addTearDown(installer.close);
    expect(installer.candidateDirs(), hasLength(1));
    expect(installer.manifestId(pkg.path), 'desk-pet');
  });

  test('installAll 先 install 再带已有启用项 enable', () async {
    final Directory root = Directory.systemTemp.createTempSync('l2d-fn-');
    addTearDown(() => root.deleteSync(recursive: true));
    final Directory pkg = Directory(
      '${root.path}${Platform.pathSeparator}mods-packages${Platform.pathSeparator}desk-pet',
    )..createSync(recursive: true);
    File('${pkg.path}${Platform.pathSeparator}mod.toml').writeAsStringSync(
      'schema = 2\nid = "desk-pet"\nname = "桌宠"\nversion = "1.0.0"\n',
    );
    final List<String> bodies = <String>[];
    final MockClient client = MockClient((http.Request request) async {
      if (request.method == 'GET') {
        return http.Response(
          jsonEncode(<String, Object>{
            'discovered': <Object>[
              <String, Object>{'id': 'other-mod', 'enabled': true},
            ],
          }),
          200,
        );
      }
      bodies.add(request.body);
      return http.Response('{"ok":true}', 200);
    });
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: client,
    );
    final FunctionPackageInstallResult result = await installer.installAll();
    installer.close();
    expect(result.installed, <String>['desk-pet']);
    expect(result.message, contains('已安装并启用：desk-pet'));
    expect(bodies, hasLength(2));
    expect(bodies.first, contains('"install"'));
    expect(bodies.last, contains('"enabled":["other-mod","desk-pet"]'));
  });

  testWidgets('就绪时启动器有安装功能包入口，点击回调并显示结果', (WidgetTester tester) async {
    var taps = 0;
    await tester.pumpWidget(
      MaterialApp(
        theme: buildAppTheme(),
        home: LauncherView(
          snapshot: const LauncherSnapshot(
            phase: LauncherPhase.ready,
            pid: 4,
            port: 18080,
            message: '宿主已就绪',
          ),
          onStart: () async {},
          onStop: () async {},
          onInstallPackages: () async {
            taps += 1;
          },
        ),
      ),
    );
    expect(find.text('安装功能包'), findsOneWidget);
    await tester.tap(find.text('安装功能包'));
    await tester.pump();
    expect(taps, 1);
  });
}
