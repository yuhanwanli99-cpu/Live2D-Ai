import 'dart:convert';
import 'dart:io';

import 'background_store.dart';

class DiskBackgroundStore implements BackgroundStore {
  DiskBackgroundStore(String configDir)
    : _directory = Directory('$configDir/backgrounds');

  final Directory _directory;
  File _file(String id) =>
      File('${_directory.path}/${base64Url.encode(utf8.encode(id))}.image');

  @override
  Future<BackgroundRead> readChecked(String id) async {
    try {
      return BackgroundRead.found(await _file(id).readAsString());
    } on PathNotFoundException {
      return const BackgroundRead.missing();
    } on FileSystemException {
      return const BackgroundRead.failed();
    }
  }

  @override
  Future<String?> read(String id) async => (await readChecked(id)).dataUrl;

  @override
  Future<bool> probe() async {
    try {
      await _directory.create(recursive: true);
      await _directory.list().isEmpty;
      return true;
    } on FileSystemException {
      return false;
    }
  }

  @override
  Future<bool> put(String id, String dataUrl) async {
    final file = _file(id);
    try {
      await _directory.create(recursive: true);
      final next = await _directory.createTemp('write-');
      try {
        final image = await File('${next.path}/image')
            .writeAsString(dataUrl, flush: true);
        await image.rename(file.path);
        return true;
      } finally {
        await next.delete(recursive: true);
      }
    } on FileSystemException {
      return false;
    }
  }

  @override
  Future<void> delete(String id) async {
    try {
      await _file(id).delete();
    } on FileSystemException {
      // 图片已删或磁盘暂不可写，下次启动还可清理。
    }
  }

  @override
  Future<Set<String>> keys() async {
    final result = <String>{};
    try {
      await for (final file in _directory.list(followLinks: false)) {
        final name = file.uri.pathSegments.last;
        if (file is! File || !name.endsWith('.image')) continue;
        try {
          result.add(
            utf8.decode(base64Url.decode(name.substring(0, name.length - 6))),
          );
        } on FormatException {
          continue;
        }
      }
    } on FileSystemException {
      return {};
    }
    return result;
  }

  @override
  Future<void> retainOnly(Set<String> ids) async {
    for (final id in (await keys()).difference(ids)) {
      await delete(id);
    }
  }
}
