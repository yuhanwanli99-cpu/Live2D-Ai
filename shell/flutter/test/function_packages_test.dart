import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:live2d_ai_shell/launcher/function_packages.dart';
import 'package:live2d_ai_shell/launcher/function_packages_dialog.dart';
import 'package:live2d_ai_shell/ui/theme.dart';

void main() {
  test('独立目录只安装选中的包，保留已启用的 Mod', () async {
    final Directory portableRoot = _tempRoot();
    final Directory downloads = _tempRoot();
    final Directory package = Directory(
      '${downloads.path}${Platform.pathSeparator}桌宠 2.0',
    )..createSync();
    File('${package.path}${Platform.pathSeparator}mod.toml')
        .writeAsStringSync('schema = 2\nid = "desk-pet"\n');
    for (int index = 0; index < 8; index += 1) {
      _writePackage(portableRoot, 'bundled-$index', 'bundled-$index');
    }
    final _FakeHost host = _FakeHost(
      installed: <String>['other-mod'],
      enabled: <String>['other-mod'],
    );
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: portableRoot.path,
      client: host.client,
    );
    addTearDown(installer.close);

    final FunctionPackageInstallResult result = await installer
        .installDirectory(package.path);
    expect(result.installed, <String>['desk-pet']);
    expect(host.installed, <String>{'other-mod', 'desk-pet'});
    expect(host.postBodies.map(_decode), <Map<String, Object?>>[
      <String, Object?>{
        'enabled': <String>['other-mod', 'desk-pet'],
        'install': package.path,
      },
    ]);
    final InstalledFunctionPackage deskPet = (await installer.listInstalled())
        .singleWhere((InstalledFunctionPackage mod) => mod.id == 'desk-pet');
    await installer.setEnabled(deskPet, false);
    expect(host.enabled, <String>{'other-mod'});
  });

  test('单包卸载只提交目标 ID，保留其他包的启用状态', () async {
    final Directory root = _tempRoot();
    final _FakeHost host = _FakeHost(
      installed: <String>['first', 'second'],
      enabled: <String>['first', 'second'],
    );
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: host.client,
    );
    addTearDown(installer.close);
    final InstalledFunctionPackage first =
        (await installer.listInstalled()).first;
    expect(first.canUninstall, isTrue);
    await installer.uninstall(first);
    expect(host.postBodies.map(_decode), <Map<String, Object?>>[
      <String, Object?>{'uninstall': 'first'},
    ]);
    expect(host.installed, <String>{'second'});
    expect(host.enabled, <String>{'second'});
  });

  test('拒绝没有根表清单 id 的目录，不发起 HTTP', () async {
    final Directory package = _tempRoot();
    File('${package.path}${Platform.pathSeparator}mod.toml')
        .writeAsStringSync('[launch]\nid = "not-the-package"\n');
    final _FakeHost host = _FakeHost();
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: package.path,
      client: host.client,
    );
    addTearDown(installer.close);
    expect(
      (await installer.installDirectory(package.path)).message,
      contains('有效 mod.toml'),
    );
    expect(host.gets, 0);
    expect(host.postBodies, isEmpty);
  });

  testWidgets('空包可选本地功能包，确认后才安装', (WidgetTester tester) async {
    final Directory root = _tempRoot();
    final String package = _writePackage(root, 'desk-pet', 'desk-pet');
    final _FakeHost host = _FakeHost();
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: host.client,
    );
    addTearDown(installer.close);
    await tester.pumpWidget(
      MaterialApp(
        home: FunctionPackagesDialog(
          installer: installer,
          pickDirectory: () async => package,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('尚未安装功能包'), findsOneWidget);
    await tester.tap(find.text('选择功能包目录'));
    await tester.pumpAndSettle();
    expect(host.postBodies, isEmpty);
    await tester.tap(find.text('安装并启用'));
    await tester.pumpAndSettle();
    expect(find.widgetWithText(SwitchListTile, 'desk-pet'), findsOneWidget);
    expect(host.enabled, <String>{'desk-pet'});
  });
  test('candidateDirs 只收含 mod.toml 的子目录，manifestId 读清单 id', () {
    final Directory root = _tempRoot();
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

  test('installAll 单包：安装前 GET、install+enable 一次提交、结束后复检', () async {
    final Directory root = _tempRoot();
    final String dir = _writePackage(root, 'desk-pet', 'desk-pet');
    final _FakeHost host = _FakeHost(
      installed: <String>['other-mod'],
      enabled: <String>['other-mod'],
    );
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: host.client,
    );
    addTearDown(installer.close);
    final FunctionPackageInstallResult result = await installer.installAll();
    expect(result.installed, <String>['desk-pet']);
    expect(result.message, contains('已安装并启用：desk-pet'));
    expect(result.message, contains('已启用：other-mod'));
    // 安装前一次 + 全部结束后校正一次。
    expect(host.gets, 2);
    expect(host.postBodies, hasLength(1));
    final Map<String, Object?> body = _decode(host.postBodies.single);
    expect(body['install'], dir);
    expect(body['enabled'], <String>['other-mod', 'desk-pet']);
    expect(_statusOf(result, 'desk-pet').state, FunctionPackageState.installed);
    expect(
      _statusOf(result, 'other-mod').state,
      FunctionPackageState.alreadyRunning,
    );
  });

  test('installAll 批量：累积 enabled、解析 failed、失败后继续', () async {
    final Directory root = _tempRoot();
    // 目录名带序号：候选目录按名字排序后依次处理 good1、bad、good2。
    final String dirGood1 = _writePackage(root, '1-good1', 'good1');
    final String dirBad = _writePackage(root, '2-bad', 'bad');
    final String dirGood2 = _writePackage(root, '3-good2', 'good2');
    final _FakeHost host = _FakeHost(
      installed: <String>['old-pack'],
      enabled: <String>['old-pack'],
      startFailures: <String, String>{
        'bad': 'schema2 进程未在 15 秒内出现 READY 行（启动超时）',
      },
    );
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: host.client,
    );
    addTearDown(installer.close);
    final FunctionPackageInstallResult result = await installer.installAll();

    expect(host.gets, 2);
    // good1 安装+启用、bad 安装+启用（失败）、bad 清理勾选、good2 安装+启用。
    expect(host.postBodies, hasLength(4));
    final List<Map<String, Object?>> posts = <Map<String, Object?>>[
      for (final String body in host.postBodies) _decode(body),
    ];
    // 初始 enabled=[old-pack]；good1 一步安装+启用。
    expect(posts[0]['enabled'], <String>['old-pack', 'good1']);
    expect(posts[0]['install'], dirGood1);
    // bad 的请求会把自己带上（宿主先落勾选再启动），响应 failed 后必须清理。
    expect(posts[1]['enabled'], <String>['old-pack', 'good1', 'bad']);
    expect(posts[1]['install'], dirBad);
    // 清理请求：把失败包从宿主勾选里摘掉，不带 bad 也不再带 install。
    expect(posts[2].containsKey('install'), isFalse);
    expect(posts[2]['enabled'], <String>['old-pack', 'good1']);
    // 清理后 good2 仍继续处理，请求里没有 bad。
    expect(posts[3]['enabled'], <String>['old-pack', 'good1', 'good2']);
    expect(posts[3]['install'], dirGood2);
    // 最终 GET 响应里 bad 必须 enabled=false，其余仍启用。
    expect(host.getEnabledSnapshots, hasLength(2));
    expect(host.getEnabledSnapshots.last.contains('bad'), isFalse);
    expect(
      host.getEnabledSnapshots.last,
      containsAll(<String>['old-pack', 'good1', 'good2']),
    );

    expect(result.installed, <String>['good1', 'good2']);
    expect(
      result.statuses.map((FunctionPackageStatus status) => status.id),
      <String>['old-pack', 'good1', 'bad', 'good2'],
    );
    expect(
      _statusOf(result, 'old-pack').state,
      FunctionPackageState.alreadyRunning,
    );
    expect(_statusOf(result, 'good1').state, FunctionPackageState.installed);
    expect(_statusOf(result, 'bad').state, FunctionPackageState.startFailed);
    expect(_statusOf(result, 'bad').detail, contains('READY'));
    expect(_statusOf(result, 'good2').state, FunctionPackageState.installed);

    expect(result.message, contains('已启用：old-pack'));
    expect(result.message, contains('已安装并启用：good1'));
    expect(result.message, contains('启动失败：bad'));
    expect(result.message, contains('READY'));
    expect(result.message, contains('已安装并启用：good2'));
    // 逐包一行，启动器按多行文本显示。
    expect(result.message.split('\n'), hasLength(4));
  });

  test('installAll 启动失败后把包从宿主勾选里摘掉', () async {
    final Directory root = _tempRoot();
    final String dirBad = _writePackage(root, 'only-bad', 'bad');
    final _FakeHost host = _FakeHost(
      startFailures: <String, String>{'bad': 'schema2 进程退出码 2（FAIL）'},
    );
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: host.client,
    );
    addTearDown(installer.close);
    final FunctionPackageInstallResult result = await installer.installAll();

    // 失败包是唯一/最后一个包：仍要发清理请求，否则宿主会保持 enabled=true。
    expect(host.postBodies, hasLength(2));
    final List<Map<String, Object?>> posts = <Map<String, Object?>>[
      for (final String body in host.postBodies) _decode(body),
    ];
    expect(posts[0]['enabled'], <String>['bad']);
    expect(posts[0]['install'], dirBad);
    expect(posts[1].containsKey('install'), isFalse);
    expect(posts[1]['enabled'], isEmpty);
    // 最终 GET 响应里 bad enabled=false。
    expect(host.getEnabledSnapshots.last.contains('bad'), isFalse);
    expect(host.getEnabledSnapshots.last, isEmpty);
    expect(_statusOf(result, 'bad').state, FunctionPackageState.startFailed);
    expect(_statusOf(result, 'bad').detail, contains('FAIL'));
    expect(result.message, contains('启动失败：bad'));
    expect(result.message, contains('FAIL'));
    expect(result.installed, isEmpty);
  });

  test('installAll 已安装未启用：不发 install，只 enable', () async {
    final Directory root = _tempRoot();
    _writePackage(root, 'installed-mod', 'installed-mod');
    final _FakeHost host = _FakeHost(installed: <String>['installed-mod']);
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: host.client,
    );
    addTearDown(installer.close);
    final FunctionPackageInstallResult result = await installer.installAll();

    expect(host.postBodies, hasLength(1));
    final Map<String, Object?> body = _decode(host.postBodies.single);
    expect(body.containsKey('install'), isFalse);
    expect(body['enabled'], <String>['installed-mod']);
    expect(result.installed, <String>['installed-mod']);
    expect(
      _statusOf(result, 'installed-mod').state,
      FunctionPackageState.installed,
    );
    expect(result.message, contains('已安装并启用：installed-mod'));
  });

  test('installAll install_failed 已安装：退回只启用且后续包继续', () async {
    final Directory root = _tempRoot();
    final String dirP1 = _writePackage(root, 'p1', 'p1');
    final String dirP2 = _writePackage(root, 'p2', 'p2');
    final _FakeHost host = _FakeHost(
      // 模拟扫描与 POST 之间已被别的进程装上：宿主 400 install_failed。
      installAlreadyInstalled: <String, String>{'p1': 'p1 已经安装'},
    );
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: host.client,
    );
    addTearDown(installer.close);
    final FunctionPackageInstallResult result = await installer.installAll();

    expect(host.postBodies, hasLength(3));
    final List<Map<String, Object?>> posts = <Map<String, Object?>>[
      for (final String body in host.postBodies) _decode(body),
    ];
    expect(posts[0]['enabled'], <String>['p1']);
    expect(posts[0]['install'], dirP1);
    // 400 之后退回只 enable，不再发 install。
    expect(posts[1].containsKey('install'), isFalse);
    expect(posts[1]['enabled'], <String>['p1']);
    // 后续包继续处理，并带上 p1。
    expect(posts[2]['enabled'], <String>['p1', 'p2']);
    expect(posts[2]['install'], dirP2);

    expect(result.installed, <String>['p1', 'p2']);
    expect(_statusOf(result, 'p1').state, FunctionPackageState.installed);
    expect(_statusOf(result, 'p2').state, FunctionPackageState.installed);
    expect(result.message, contains('已安装并启用：p1'));
    expect(result.message, contains('已安装并启用：p2'));
  });

  test('installAll 不可选包：记失败原因、不提交安装', () async {
    final Directory root = _tempRoot();
    _writePackage(root, 'broken', 'broken');
    final _FakeHost host = _FakeHost(
      installed: <String>['broken'],
      unavailable: <String, String>{
        'broken': '缺少依赖 base@1.0（依赖链：broken -> base）',
      },
    );
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: host.client,
    );
    addTearDown(installer.close);
    final FunctionPackageInstallResult result = await installer.installAll();

    expect(host.postBodies, isEmpty);
    expect(result.installed, isEmpty);
    final FunctionPackageStatus status = _statusOf(result, 'broken');
    expect(status.state, FunctionPackageState.unavailable);
    expect(status.detail, contains('缺少依赖'));
    expect(result.message, contains('不可选：broken'));
    expect(result.message, contains('缺少依赖'));
  });

  test('installAll 没有功能包目录：明确提示且不发请求', () async {
    final Directory root = _tempRoot();
    Directory('${root.path}${Platform.pathSeparator}mods-packages')
        .createSync(recursive: true);
    final _FakeHost host = _FakeHost();
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: host.client,
    );
    addTearDown(installer.close);
    final FunctionPackageInstallResult result = await installer.installAll();
    expect(result.installed, isEmpty);
    expect(result.message, '安装目录未附带功能包。可以选择已解压的功能包目录。');
    expect(host.gets, 0);
    expect(host.postBodies, isEmpty);
  });

  test('installAll 已安装且已启用：重复点击不动它，报已启用', () async {
    final Directory root = _tempRoot();
    _writePackage(root, 'desk-pet', 'desk-pet');
    final _FakeHost host = _FakeHost(
      installed: <String>['desk-pet'],
      enabled: <String>['desk-pet'],
    );
    final FunctionPackageInstaller installer = FunctionPackageInstaller(
      port: 18080,
      baseDir: root.path,
      client: host.client,
    );
    addTearDown(installer.close);
    final FunctionPackageInstallResult result = await installer.installAll();
    // 已启用项不再 install / enable，原样保留。
    expect(host.postBodies, isEmpty);
    expect(result.installed, isEmpty);
    expect(
      _statusOf(result, 'desk-pet').state,
      FunctionPackageState.alreadyRunning,
    );
    expect(result.message, contains('已启用：desk-pet'));
  });
}

Directory _tempRoot() {
  final Directory root = Directory.systemTemp.createTempSync('l2d-fn-');
  addTearDown(() => root.deleteSync(recursive: true));
  return root;
}

String _writePackage(Directory root, String dirName, String id) {
  final String sep = Platform.pathSeparator;
  final Directory pkg = Directory('${root.path}${sep}mods-packages$sep$dirName')
    ..createSync(recursive: true);
  File('${pkg.path}${sep}mod.toml').writeAsStringSync(
    'schema = 2\nid = "$id"\nname = "$id"\nversion = "0.1.0"\n',
  );
  return pkg.path;
}

Map<String, Object?> _decode(String body) {
  return (jsonDecode(body) as Map).cast<String, Object?>();
}

FunctionPackageStatus _statusOf(
  FunctionPackageInstallResult result,
  String id,
) {
  return result.statuses.firstWhere(
    (FunctionPackageStatus status) => status.id == id,
  );
}

/// 假宿主的响应必须显式按 UTF-8 编码：http.Response(String) 默认 latin1。
http.Response _jsonResponse(Object body, int statusCode) {
  return http.Response.bytes(
    utf8.encode(jsonEncode(body)),
    statusCode,
    headers: <String, String>{
      'content-type': 'application/json; charset=utf-8',
    },
  );
}

/// 有状态的假宿主：GET 只读当前状态；POST 按 enabled 累积并模拟 failed。
class _FakeHost {
  _FakeHost({
    Iterable<String> enabled = const <String>[],
    Iterable<String> installed = const <String>[],
    Map<String, String> unavailable = const <String, String>{},
    Map<String, String> startFailures = const <String, String>{},
    Map<String, String> installAlreadyInstalled = const <String, String>{},
  }) : enabled = <String>{...enabled},
       installed = <String>{...installed},
       unavailable = <String, String>{...unavailable},
       startFailures = <String, String>{...startFailures},
       installAlreadyInstalled = <String, String>{...installAlreadyInstalled};

  final Set<String> enabled;
  final Set<String> installed;
  final Map<String, String> unavailable;
  final Map<String, String> startFailures;
  final Map<String, String> installAlreadyInstalled;

  final List<String> postBodies = <String>[];
  final List<Set<String>> getEnabledSnapshots = <Set<String>>[];
  int gets = 0;

  late final MockClient client = MockClient(_handle);

  Future<http.Response> _handle(http.Request request) async {
    if (request.method == 'GET') {
      gets += 1;
      getEnabledSnapshots.add(<String>{...enabled});
      return _jsonResponse(<String, Object>{
        'discovered': <Object>[
          for (final String id in installed)
            <String, Object?>{
              'id': id,
              'name': id,
              'version': '0.1.0',
              'selectable': !unavailable.containsKey(id),
              'reason': unavailable[id],
              'enabled': enabled.contains(id),
              'can_uninstall': true,
              'launch_mode': 'with_app',
            },
        ],
      }, 200);
    }
    postBodies.add(request.body);
    final Map<String, Object?> body = _decode(request.body);
    final Object? uninstall = body['uninstall'];
    if (uninstall is String) {
      installed.remove(uninstall);
      enabled.remove(uninstall);
      return _jsonResponse(<String, Object>{'ok': true}, 200);
    }
    final List<String> wanted = <String>[
      for (final Object? item in (body['enabled'] as List? ?? <Object?>[]))
        if (item is String) item,
    ];
    final Object? install = body['install'];
    if (install is String) {
      final String id = _idForInstall(install);
      final String? race = installAlreadyInstalled[id];
      if (race != null) {
        // 模拟「扫描时还没装、POST 时已被别人装上」：宿主 400 install_failed。
        installed.add(id);
        return _jsonResponse(<String, Object>{
          'error': <String, Object>{'code': 'install_failed', 'message': race},
        }, 400);
      }
      installed.add(id);
    }
    final Set<String> previouslyEnabled = <String>{...enabled};
    enabled
      ..clear()
      ..addAll(wanted.where((String id) => installed.contains(id)));
    final List<String> started = <String>[];
    final List<Map<String, String>> failed = <Map<String, String>>[];
    for (final String id in wanted) {
      if (!installed.contains(id) || previouslyEnabled.contains(id)) continue;
      final String? reason = startFailures[id];
      if (reason == null) {
        started.add(id);
      } else {
        failed.add(<String, String>{'id': id, 'reason': reason});
      }
    }
    return _jsonResponse(<String, Object>{
      'ok': true,
      'changed': true,
      'selectable': installed.length,
      'started': started,
      'stopped': <String>[],
      'failed': failed,
    }, 200);
  }
}

/// 安装目录名可以带版本/序号前缀；宿主装的是清单里的 id。
String _idForInstall(String install) {
  final String sep = Platform.pathSeparator;
  final File manifest = File('$install${sep}mod.toml');
  if (manifest.existsSync()) {
    final RegExpMatch? match = RegExp(
      r'^\s*id\s*=\s*"([a-z0-9-]+)"',
      multiLine: true,
    ).firstMatch(manifest.readAsStringSync());
    if (match != null) return match.group(1)!;
  }
  return install.split(sep).last;
}
