/// 宿主未启动时的本机功能包读写（直接扫描 `mods/*/mod.toml` 与 `mods.json`）。
///
/// 让用户在启动宿主前就能查看并勾选本次要启用的 Mod，不提前拉起任何子进程。
library;

import 'dart:convert';
import 'dart:io';

import 'function_packages.dart';

class LocalModsStore {
  const LocalModsStore(this.configDir);

  final String configDir;

  File get _modsJsonFile => File('$configDir/mods.json');
  Directory get _modsDir => Directory('$configDir/mods');

  Future<List<InstalledFunctionPackage>> listInstalled() async {
    final Map<String, Object?> state = await _readModsJson();
    final Map<String, Object?> modsMap = _asMap(state['mods']);
    final List<InstalledFunctionPackage> items = <InstalledFunctionPackage>[];

    if (await _modsDir.exists()) {
      final List<FileSystemEntity> entries = await _modsDir.list().toList()
        ..sort((FileSystemEntity a, FileSystemEntity b) => a.path.compareTo(b.path));
      for (final FileSystemEntity entity in entries) {
        if (entity is! Directory) continue;
        final File manifest = File('${entity.path}/mod.toml');
        if (!await manifest.exists()) continue;
        final String text;
        try {
          text = await manifest.readAsString();
        } catch (_) {
          continue;
        }
        final String id = _tomlString(text, 'id') ?? _basename(entity.path);
        final String name = _tomlString(text, 'name') ?? id;
        final String version = _tomlString(text, 'version') ?? '';
        final Map<String, Object?> modCfg = _asMap(modsMap[id]);
        final bool enabled = modCfg['enabled'] == true;
        items.add(
          InstalledFunctionPackage(
            id: id,
            name: name,
            version: version,
            enabled: enabled,
            selectable: true,
            canUninstall: false,
          ),
        );
      }
    }
    items.sort(
      (InstalledFunctionPackage a, InstalledFunctionPackage b) =>
          a.id.compareTo(b.id),
    );
    return items;
  }

  Future<void> setEnabled(String modId, bool enabled) async {
    final Map<String, Object?> root = await _readModsJson();
    final Map<String, Object?> modsMap = Map<String, Object?>.from(
      _asMap(root['mods']),
    );
    final Map<String, Object?> entry = Map<String, Object?>.from(
      _asMap(modsMap[modId]),
    );
    entry['enabled'] = enabled;
    modsMap[modId] = entry;
    root['mods'] = modsMap;

    await _modsJsonFile.parent.create(recursive: true);
    const JsonEncoder encoder = JsonEncoder.withIndent('  ');
    final File tmp = File('${_modsJsonFile.path}.tmp');
    await tmp.writeAsString('${encoder.convert(root)}\n');
    await tmp.rename(_modsJsonFile.path);
  }

  Future<Map<String, Object?>> _readModsJson() async {
    if (!await _modsJsonFile.exists()) return <String, Object?>{};
    try {
      final Object? parsed = jsonDecode(await _modsJsonFile.readAsString());
      return parsed is Map<String, Object?>
          ? Map<String, Object?>.from(parsed)
          : <String, Object?>{};
    } catch (_) {
      return <String, Object?>{};
    }
  }

  Map<String, Object?> _asMap(Object? raw) {
    if (raw is Map<String, Object?>) return raw;
    if (raw is Map) {
      return raw.map((Object? k, Object? v) => MapEntry('$k', v));
    }
    return const <String, Object?>{};
  }

  String? _tomlString(String text, String key) {
    final RegExp pattern = RegExp(
      '^\\s*$key\\s*=\\s*"([^"]*)"',
      multiLine: true,
    );
    return pattern.firstMatch(text)?.group(1);
  }

  String _basename(String path) {
    final List<String> parts = path
        .replaceAll('\\', '/')
        .split('/')
        .where((String s) => s.isNotEmpty)
        .toList();
    return parts.isEmpty ? path : parts.last;
  }
}
