import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:live2d_ai_shell/chat/chat_message.dart';
import 'package:live2d_ai_shell/chat/chat_session.dart';
import 'package:live2d_ai_shell/launcher/session_client.dart';

void main() {
  late Directory directory;
  late SessionHistoryFile storage;
  final List<Map<String, dynamic>> requests = <Map<String, dynamic>>[];

  setUp(() async {
    directory = await Directory.systemTemp.createTemp('live2d-native-chat-');
    storage = SessionHistoryFile(File('${directory.path}/home/chat.json'));
    requests.clear();
  });

  tearDown(() async {
    await directory.delete(recursive: true);
  });

  Future<SessionController> controller({bool showReasoning = false}) async {
    final SessionController session = SessionController(
      port: 18999,
      client: MockClient((http.Request request) async {
        if (request.method == 'GET') {
          return http.Response(
            jsonEncode(<String, Object>{
              'llm': <String, bool>{'show_reasoning': showReasoning},
            }),
            200,
          );
        }
        requests.add(jsonDecode(request.body) as Map<String, dynamic>);
        return http.Response('{"accepted":true}', 200);
      }),
    );
    addTearDown(session.close);
    await session.enableLocalHistory(file: storage);
    await session.loadSettings();
    return session;
  }

  void signal(
    SessionController session,
    String type,
    Map<String, Object> data,
  ) {
    session.takeFrame(jsonEncode(<String, Object>{'type': type, 'data': data}));
  }

  Future<void> complete(
    SessionController session,
    String question,
    String answer, {
    int epoch = 1,
    String thinking = '',
  }) async {
    expect(await session.send(question), isTrue);
    final Object id = session.sessions.activeId!;
    signal(session, 'user_line', <String, Object>{
      'epoch': epoch,
      'session_id': id,
      'text': question,
    });
    if (thinking.isNotEmpty) {
      signal(session, 'reasoning_delta', <String, Object>{
        'epoch': epoch,
        'text': thinking,
      });
      expect(session.reasoning, session.settings.showReasoning ? thinking : '');
    }
    signal(session, 'text_delta', <String, Object>{
      'epoch': epoch + 1,
      'sentence_seq': 10,
      'text': '另一个窗口的消息',
    });
    signal(session, 'text_delta', <String, Object>{
      'epoch': epoch,
      'sentence_seq': 1,
      'text': answer,
    });
    signal(session, 'turn_state', <String, Object>{
      'epoch': epoch,
      'status': 'completed',
    });
    expect(await session.waitForTurn(const Duration(seconds: 1)), isTrue);
  }

  test('导入 Web 历史，重开后可读取且重复导入不会覆盖', () async {
    final SessionController desktop = await controller();
    await complete(desktop, '本机问', '本机答');
    final String desktopId = desktop.sessions.activeId!;
    final DateTime created = DateTime.utc(2026, 12, 8);
    final ChatSession web = ChatSession(
      id: 'web-chat',
      title: '网页历史',
      createdAt: created,
      updatedAt: created,
      messages: <ChatMessage>[
        ChatMessage(role: ChatRole.user, text: '网页问'),
        ChatMessage(role: ChatRole.assistant, text: '网页答'),
      ],
    );
    final File archive = File('${directory.path}/web.json');
    await archive.writeAsString(
      jsonEncode(
        ChatSessionStore(
          sessions: <ChatSession>[web],
          activeId: web.id,
        ).toJson(),
      ),
    );

    expect(await desktop.importWebHistory(archive.path), 1);
    expect(desktop.sessions.activeId, desktopId);
    await desktop.selectSession(web.id);
    await desktop.renameSession(web.id, '桌面已重命名');
    expect(await desktop.importWebHistory(archive.path), 0);

    final SessionController reopened = await controller();
    expect(reopened.sessions.sessions, hasLength(2));
    expect(reopened.sessions.active?.title, '桌面已重命名');
    expect(reopened.history.map((turn) => turn.text), ['网页问', '网页答']);
  });

  test('损坏的导入文件不会更改原生存档', () async {
    final SessionController desktop = await controller();
    await complete(desktop, '本机问', '本机答');
    final String original = await storage.file.readAsString();
    final File archive = File('${directory.path}/web.json');
    await archive.writeAsString(
      '{"version":2,"sessions":[{"id":"bad","messages":[42]}]}',
    );

    await expectLater(
      desktop.importWebHistory(archive.path),
      throwsFormatException,
    );
    expect(await storage.file.readAsString(), original);
    expect(desktop.sessions.sessions, hasLength(1));
  });

  test('导入超过会话上限时保留现有存档', () async {
    final SessionController desktop = await controller();
    await complete(desktop, '本机问', '本机答');
    final String original = await storage.file.readAsString();
    final DateTime time = DateTime.utc(2026, 12, 8);
    final File archive = File('${directory.path}/web.json');
    await archive.writeAsString(
      jsonEncode(
        ChatSessionStore(
          sessions: <ChatSession>[
            for (int i = 0; i < ChatSessionStore.maxSessions; i++)
              ChatSession(id: 'web-$i', createdAt: time, updatedAt: time),
          ],
        ).toJson(),
      ),
    );

    await expectLater(
      desktop.importWebHistory(archive.path),
      throwsA(predicate((Object error) => error.toString().contains('超过'))),
    );
    expect(await storage.file.readAsString(), original);
    expect(desktop.sessions.sessions, hasLength(1));
  });

  test('可在原生窗口重新打开历史，使用独立的会话上下文', () async {
    final SessionController first = await controller();

    expect(await storage.file.exists(), isFalse);
    await complete(first, '第一问', '第一答');
    final String firstId = first.sessions.activeId!;
    await first.renameSession(firstId, '私聊');
    await first.createSession();
    final String secondId = first.sessions.activeId!;
    await complete(first, '另一问', '另一答');
    expect(requests.last['history'], isEmpty);
    expect(requests.last['session_id'], secondId);

    final SessionController reopened = await controller();

    expect(reopened.transcript, contains('另一答'));
    await reopened.selectSession(firstId);
    expect(reopened.sessions.active!.title, '私聊');
    expect(reopened.transcript, '你\n第一问\n\n助手\n第一答');
    await complete(reopened, '接着问', '接着答');
    expect(requests.last['history'], <Object>[
      <String, String>{'role': 'user', 'text': '第一问'},
      <String, String>{'role': 'assistant', 'text': '第一答'},
    ]);

    await reopened.clearHistory();
    final SessionController last = await controller();

    expect(last.sessions.activeId, firstId);
    expect(last.sessions.active!.title, '私聊');
    expect(last.lines, isEmpty);
    await last.selectSession(secondId);
    expect(last.transcript, contains('另一答'));
    await last.deleteSession(secondId);
    expect(last.sessions.byRecency.map((session) => session.id), <String>[
      firstId,
    ]);
  });

  test('旧窗口的改名会与另一窗口写入的会话合并', () async {
    final SessionController left = await controller();
    await left.createSession();
    final String firstId = left.sessions.activeId!;
    final SessionController right = await controller();

    await right.createSession();
    final String secondId = right.sessions.activeId!;
    await left.renameSession(firstId, '保留左右两边');
    expect(
      left.sessions.byRecency.map((session) => session.id),
      containsAll(<String>[firstId, secondId]),
    );
    expect(
      left.sessions.byRecency
          .firstWhere((session) => session.id == firstId)
          .title,
      '保留左右两边',
    );
  });

  test('无法解析的存档保留在磁盘上，新回复还能在本窗口显示', () async {
    await storage.file.parent.create(recursive: true);
    await storage.file.writeAsString('broken');
    final SessionController session = await controller();

    expect(session.historyNotice, contains('无法读取'));
    await complete(session, '还能聊天吗', '能');
    expect(session.transcript, contains('能'));
    expect(session.historyNotice, contains('写入失败'));
    expect(await storage.file.readAsString(), 'broken');
  });

  test('只保存已启用的思考正文，重开可查看且上下文不包含思考', () async {
    final SessionController optedIn = await controller(showReasoning: true);
    final String thought = List<String>.filled(
      kPersistedReasoningMaxChars + 7,
      '😀',
    ).join();
    await complete(optedIn, '开始想一想', '得到答案', thinking: thought);
    final SessionController reopened = await controller();
    expect(reopened.lines.last.reasoning, capPersistedReasoning(thought));
    expect(reopened.reasoning, isEmpty);
    await complete(reopened, '不需要思考', '普通答案', thinking: '此段不能留存');
    expect(reopened.lines.last.reasoning, isEmpty);
    expect(requests.last['history'], <Object>[
      <String, String>{'role': 'user', 'text': '开始想一想'},
      <String, String>{'role': 'assistant', 'text': '得到答案'},
    ]);
  });

  test('暂留上一份完整存档时可以恢复', () async {
    final SessionController first = await controller();
    await first.createSession();
    final String id = first.sessions.activeId!;
    await storage.file.rename('${storage.file.path}.previous');
    final SessionController reopened = await controller();

    expect(reopened.sessions.activeId, id);
    await reopened.renameSession(id, '恢复');
    expect(await storage.file.exists(), isTrue);
    expect(await File('${storage.file.path}.previous').exists(), isFalse);
  });
}
