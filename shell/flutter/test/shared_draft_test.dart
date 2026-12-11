import 'dart:async';
import 'dart:convert';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:live2d_ai_shell/api/api_client.dart';
import 'package:live2d_ai_shell/chat/shared_draft.dart';

const _limit = 32 * 1024;
const _debounce = Duration(milliseconds: 400);

class _Host {
  int revision = 0;
  String text = '';
  int reads = 0;
  final writes = <String>[];
  Completer<void>? delayRead;
  Completer<void>? delayWrite;
  int? status;
  bool disconnected = false;

  Future<http.Response> handle(http.Request request) async {
    final body = jsonDecode(request.body) as Map<String, dynamic>;
    if (body.isEmpty) {
      reads++;
      await delayRead?.future;
    } else {
      final sent = body['text'] as String;
      writes.add(sent);
      await delayWrite?.future;
      if (status == null && !disconnected && body['revision'] == revision) {
        if (sent != text) {
          text = sent;
          revision++;
        }
      }
    }
    if (disconnected) throw http.ClientException('connection closed');
    return http.Response.bytes(
      utf8.encode(jsonEncode({'text': text, 'revision': revision})),
      status ?? 200,
      headers: {'content-type': 'application/json; charset=utf-8'},
    );
  }
}

class _Window {
  _Window([_Host? fixture]) : host = fixture ?? _Host() {
    draft = SharedDraft(
      input,
      ApiClient(client: MockClient(host.handle)),
      debounce: _debounce,
    );
    addTearDown(input.dispose);
    addTearDown(draft.dispose);
  }

  final _Host host;
  final input = TextEditingController();
  late final SharedDraft draft;
  final petDrafts = <String>[];

  void edit(String text) {
    input.value = TextEditingValue(
      text: text,
      selection: const TextSelection(baseOffset: 1, extentOffset: 2),
    );
  }

  Future<SharedDraftResult> switchMode() =>
      draft.switchToDeskPet(() async => petDrafts.add(host.text));

  Future<void> blocked(SharedDraftResult expected) async {
    final original = input.value;
    expect(await switchMode(), expected);
    expect(expected.message, isNotEmpty);
    expect(input.value, original);
    expect(petDrafts, isEmpty);
  }

  Future<void> saveThenClear() async {
    edit('已经保存的中文草稿');
    expect(await switchMode(), SharedDraftResult.ready);
    expect(host.text, input.text);
    petDrafts.clear();
    input.clear();
  }
}

void main() {
  test('超限中文保留原文与选区，缩短后桌宠取得逐字相同的草稿', () async {
    final window = _Window();
    final chinese = '草' * (_limit ~/ 3);
    window.edit('${chinese}稿');
    expect(utf8.encode(window.input.text).length, _limit + 1);
    await window.blocked(SharedDraftResult.tooLarge);
    expect(window.host.writes, isEmpty);
    window.edit(chinese);
    expect(utf8.encode(chinese).length, _limit - 2);
    expect(await window.switchMode(), SharedDraftResult.ready);
    expect(window.petDrafts, [chinese]);
  });

  test('包含中文且恰好 32 KiB 时可以完整交接', () async {
    final window = _Window();
    final exact = '${'你' * (_limit ~/ 3)}ab';
    expect(utf8.encode(exact).length, _limit);
    window.edit(exact);
    expect(await window.switchMode(), SharedDraftResult.ready);
    expect(window.petDrafts, [exact]);
  });

  test('宿主版本冲突保留双方内容，重试只读取另一端的草稿', () async {
    final window = _Window();
    await Future<void>.delayed(Duration.zero);
    window.host
      ..text = '桌宠的新草稿'
      ..revision = 1;
    window.edit('仍在主窗口的草稿');
    await window.blocked(SharedDraftResult.conflict);
    await window.blocked(SharedDraftResult.conflict);
    expect(window.host.writes, ['仍在主窗口的草稿']);
    expect(window.host.text, '桌宠的新草稿');
    window.input.clear();
    await window.blocked(SharedDraftResult.conflict);
    expect(window.host.text, '桌宠的新草稿');
  });

  test('旧版本返回相同内容时，桌宠仍能收到完整草稿', () async {
    final window = _Window();
    await Future<void>.delayed(Duration.zero);
    window.edit('两端一致');
    window.host
      ..revision = 1
      ..text = '两端一致';
    expect(await window.switchMode(), SharedDraftResult.ready);
    expect(window.petDrafts, ['两端一致']);
  });

  test('首次读取延迟时打字，点击切换会等到该文本真正写入', () async {
    final read = Completer<void>();
    final window = _Window(_Host()..delayRead = read);
    window.edit('启动时已输入');
    final switchMode = window.switchMode();
    expect(window.petDrafts, isEmpty);
    read.complete();
    expect(await switchMode, SharedDraftResult.ready);
    expect(window.petDrafts, ['启动时已输入']);
    expect(window.host.writes, ['启动时已输入']);
  });

  test('首次读取期间两端有不同草稿时保留双方内容', () async {
    final read = Completer<void>();
    final window = _Window(
      _Host()
        ..delayRead = read
        ..text = '桌宠端原文'
        ..revision = 1,
    );
    window.edit('新的主窗口草稿');
    final blocked = window.blocked(SharedDraftResult.conflict);
    read.complete();
    await blocked;
    expect(window.host.writes, isEmpty);
    expect(window.host.text, '桌宠端原文');
  });

  test('切换请求在途时继续打字，只确认发出的代次', () async {
    final window = _Window();
    await Future<void>.delayed(Duration.zero);
    final write = window.host.delayWrite = Completer<void>();
    window.edit('第一份文本');
    final switchMode = window.switchMode();
    await Future<void>.delayed(Duration.zero);
    expect(window.host.writes, ['第一份文本']);
    window.edit('更新后的完整文本');
    final edited = window.input.value;
    write.complete();
    expect(await switchMode, SharedDraftResult.edited);
    expect(window.host.text, '第一份文本');
    expect(window.input.value, edited);
    expect(window.petDrafts, isEmpty);
    expect(await window.switchMode(), SharedDraftResult.ready);
    expect(window.petDrafts, ['更新后的完整文本']);
  });

  testWidgets('切换等待在途的自动保存，交接最新的编辑', (tester) async {
    final window = _Window();
    await tester.pump();
    final write = window.host.delayWrite = Completer<void>();
    window.edit('后台自动保存');
    await tester.pump(_debounce);
    expect(window.host.writes, ['后台自动保存']);
    window.edit('切换前的完整草稿');
    final switchMode = window.switchMode();
    await tester.pump();
    expect(window.petDrafts, isEmpty);
    write.complete();
    await tester.pump();
    expect(await switchMode, SharedDraftResult.ready);
    expect(window.petDrafts, ['切换前的完整草稿']);
  });

  test('已自动保存的草稿也要在切换前再次核对', () async {
    final window = _Window();
    window.edit('已经交接过的文本');
    expect(await window.switchMode(), SharedDraftResult.ready);
    window.petDrafts.clear();
    window.host.revision++;
    window.host.text = '另一端的新文本';
    await window.blocked(SharedDraftResult.conflict);
    expect(window.host.text, '另一端的新文本');
  });

  test('宿主断开时保留文本和选区，重连后可切换', () async {
    final window = _Window();
    await Future<void>.delayed(Duration.zero);
    window.host.disconnected = true;
    window.edit('要保留的中文草稿');
    await window.blocked(SharedDraftResult.failed);
    window.host.disconnected = false;
    expect(await window.switchMode(), SharedDraftResult.ready);
    expect(window.petDrafts, ['要保留的中文草稿']);
  });

  testWidgets('宿主请求超时保留原文和选区', (tester) async {
    final window = _Window();
    await tester.pump();
    final write = window.host.delayWrite = Completer<void>();
    window.edit('超时后的草稿');
    final original = window.input.value;
    final switchMode = window.switchMode();
    await tester.pump(const Duration(seconds: 2));
    expect(await switchMode, SharedDraftResult.failed);
    expect(window.input.value, original);
    expect(window.petDrafts, isEmpty);
    write.complete();
    await tester.pump();
  });

  test('宿主拒绝写入时保留文本和选区', () async {
    final window = _Window();
    await Future<void>.delayed(Duration.zero);
    window.host.status = 400;
    window.edit('宿主拒绝时的草稿');
    await window.blocked(SharedDraftResult.failed);
    expect(window.host.text, isEmpty);
  });

  test('旧宿主无草稿能力，从未编辑时仍可切换', () async {
    final window = _Window(_Host()..status = 404);
    expect(await window.switchMode(), SharedDraftResult.ready);
    expect(window.host.writes, isEmpty);
    window.petDrafts.clear();
    window.edit('旧宿主上的原文');
    await window.blocked(SharedDraftResult.unavailable);
    window.input.clear();
    await window.blocked(SharedDraftResult.unavailable);
  });

  test('读回的中文草稿未经编辑，交接时没有写入，文本和版本保持不变', () async {
    final host = _Host()
      ..text = '宿主保存的中文草稿'
      ..revision = 6;
    final window = _Window(host);
    await Future<void>.delayed(Duration.zero);
    expect(window.input.text, host.text);
    expect(await window.switchMode(), SharedDraftResult.ready);
    expect(window.petDrafts, ['宿主保存的中文草稿']);
    expect(host.revision, 6);
    expect(host.writes, isEmpty);
  });

  test('删除被拒绝时保留空输入框，重试确认删除后才切换', () async {
    final window = _Window();
    await window.saveThenClear();
    window.host.status = 400;
    await window.blocked(SharedDraftResult.failed);
    expect(window.host.text, '已经保存的中文草稿');
    window.host.status = null;
    expect(await window.switchMode(), SharedDraftResult.ready);
    expect(window.petDrafts, ['']);
  });

  testWidgets('删除超时保留空输入框，重试确认删除后才切换', (tester) async {
    final window = _Window();
    await window.saveThenClear();
    final write = window.host.delayWrite = Completer<void>();
    final first = window.switchMode();
    await tester.pump(const Duration(seconds: 2));
    expect(await first, SharedDraftResult.failed);
    expect(window.input.text, isEmpty);
    expect(window.host.text, '已经保存的中文草稿');
    expect(window.petDrafts, isEmpty);
    window.host.delayWrite = null;
    expect(await window.switchMode(), SharedDraftResult.ready);
    expect(window.petDrafts, ['']);
    write.complete();
    await tester.pump();
  });

  test('删除遇到版本冲突时保留空输入框，另一端清空后重试才可切换', () async {
    final window = _Window();
    await window.saveThenClear();
    window.host.revision++;
    window.host.text = '桌宠另存的中文草稿';
    await window.blocked(SharedDraftResult.conflict);
    final attempted = window.host.writes.length;
    await window.blocked(SharedDraftResult.conflict);
    expect(window.host.writes.length, attempted);
    expect(window.host.text, '桌宠另存的中文草稿');
    window.host.revision++;
    window.host.text = '';
    expect(await window.switchMode(), SharedDraftResult.ready);
    expect(window.petDrafts, ['']);
  });

  test('输入法选词完成后才能交接', () async {
    final window = _Window();
    window.input.value = const TextEditingValue(
      text: '选词',
      selection: TextSelection.collapsed(offset: 2),
      composing: TextRange(start: 0, end: 2),
    );
    await window.blocked(SharedDraftResult.composing);
    expect(window.host.writes, isEmpty);
    window.input.clearComposing();
    expect(await window.switchMode(), SharedDraftResult.ready);
    expect(window.petDrafts, ['选词']);
  });
}
