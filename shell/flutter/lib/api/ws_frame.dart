/// WS 协议帧解析：**纯逻辑、无 web 依赖**，可在 VM 上单测。
///
/// # 为什么要单独成文件（设计规格 §10.2）
///
/// `api/ws_client.dart` 必须 `import 'package:web'`（`WebSocket`），
/// 于是**整帧 decode（type 分发 + 各字段解析）在 `flutter test` 里根本跑不到**——
/// 只能在浏览器里跑。这正是历史上 `action_state` 把对象当字符串解析那个缺陷
/// （`action` 永远为 null、`source`/`strength` 全丢）能长期存活的原因：
/// 9 个分支、每分支多个字段，一个都不在门禁里。
/// （`action_state` 分支本身已于 2026-09-11 随动作子系统删除——LLM 无工具、
/// 服务端不再下发该帧；这段记录保留，是为了说明本文件为什么必须存在。）
///
/// 本文件只负责「帧字符串 → 领域事件」这一个纯函数，**不含 WebSocket 生命周期**。
/// 连接/重连/定时器仍留在 `ws_client.dart`。
library;

import 'dart:convert';
import 'dart:typed_data';

/// `/ws/state` 事件基类。
///
/// 服务端每连接包装 `{"type":...,"seq":N,"ts":"...","data":{...}}`
/// （见 `web_api/ws/connection.rs`）。
sealed class WsEvent {
  const WsEvent({this.seq, this.ts});

  final int? seq;
  final String? ts;
}

/// 连接建立后的首帧（服务端立即发）。
class SubscribeAckEvent extends WsEvent {
  const SubscribeAckEvent({required this.topics, super.seq, super.ts});

  final List<String> topics;
}

/// 10s 周期保活帧。
class HeartbeatEvent extends WsEvent {
  const HeartbeatEvent({super.seq, super.ts});
}

/// `turn_state`：一轮对话收口（completed | failed）。
class TurnStateEvent extends WsEvent {
  const TurnStateEvent({
    required this.epoch,
    required this.status,
    super.seq,
    super.ts,
  });

  final int epoch;
  final String status;
}

/// `runtime_status`：voice_started / voice_ended / new_epoch / shutdown_ready。
class RuntimeStatusEvent extends WsEvent {
  const RuntimeStatusEvent({
    required this.event,
    this.epoch,
    super.seq,
    super.ts,
  });

  final String event;
  final int? epoch;
}

/// `text_delta`：LLM 流式正文片段，或完成锚点（`completed`）。
class TextDeltaEvent extends WsEvent {
  const TextDeltaEvent({
    this.epoch,
    this.text,
    this.completed,
    this.sentenceSeq,
    this.spokenOnly = false,
    super.seq,
    super.ts,
  });

  final int? epoch;
  final String? text;
  final bool? completed;

  /// 与音频帧 `sentence_seq` 同源（从 1 起）。完成锚点与旧服务端没有这个字段。
  final int? sentenceSeq;
  final bool spokenOnly;
}

/// `reasoning_delta`：推理模型的**思考**增量（2026-09-13）。
///
/// 与 [TextDeltaEvent] 严格分开，理由有二：
/// 1. **语义不同**：`text_delta` 是「会对上声音的正文」（服务端在该句语音合成完毕
///    才发），思考没有声音可对；
/// 2. **不能混**：若把思考当正文追加到气泡里，界面会把内心独白当回复显示。
///
/// 它只进气泡的「思考」折叠区；落盘时按 `ChatMessage.reasoning` 的上限截断。
class ReasoningDeltaEvent extends WsEvent {
  const ReasoningDeltaEvent({this.epoch, this.text, super.seq, super.ts});

  final int? epoch;
  final String? text;
}

/// `text_fallback`：**失败轮的正文兜底**（rc.3 N0，2026-09-13）。
///
/// 与 [TextDeltaEvent] 的消费语义**相反**：
/// - `text_delta` 是健康路径的**增量**（与声音同拍），前端**追加**；
/// - `text_fallback` 是失败路径的**一次性整段**，前端**设置**（覆盖）并标注
///   「未收尾」——这样它天然幂等，不必区分「已上屏的前缀」与「未收尾的残余」。
///
/// 服务端只在失败轮且已有正文时发它（健康轮永不发），所以它不会让文字重新跑到
/// 声音前面。
class TextFallbackEvent extends WsEvent {
  const TextFallbackEvent({this.epoch, this.text, super.seq, super.ts});

  final int? epoch;

  /// **整轮正文**（覆盖式设置，非增量片段）。
  final String? text;
}

/// `user_line`：服务端把**这一轮喂给模型的输入正文**广播回来（2026-10-14）。
///
/// 来历：弹幕（external-input Mod）经 sidecar 直接 `POST /api/v1/external/chat`，
/// **浏览器没有参加那次发送**——主链已经跑了，前端会话存档里却没有那句用户话。
/// 服务端在「`say` 被取到、投递 `TurnPrompt` 的同一处」补广播这一帧，
/// 必定在该轮任何 [TextDeltaEvent] 之前；[text] 与该轮喂给模型的 text 逐字相同。
///
/// 形状（`seq`/`ts` 由 per-connection 包装加在**根**上，与 [TextFallbackEvent]
/// 同构）：`{"type":"user_line","data":{"epoch":N,"text":"…"}}`。
/// 旧页面遇到不认识的 type 会落到 [UnknownWsEvent] 并忽略——向后兼容。
///
/// **2026-11-18（#19）新增可选 `session_id`**：这一轮**属于哪个会话**。
/// 帧是异步到达的，用户完全可能在它到达前已经切走——不带这个字段时，前端只能
/// 把 A 的那句话写进「当时的活动会话」B（历史串台）。可选 = 双向兼容：旧前端
/// 忽略未知键，旧服务端缺这个键时前端回落活动会话。
class UserLineEvent extends WsEvent {
  const UserLineEvent({
    required this.epoch,
    this.text,
    this.sessionId,
    super.seq,
    super.ts,
  });

  /// 该轮的业务代次（与 `turn_state` / `text_delta` 同源）。
  final int epoch;

  /// **本轮输入正文**；缺字段 / 非字符串 → `null`（调用方据此不写空话）。
  final String? text;

  /// 这一轮**所属会话 id**（可选；缺字段 / 非字符串 → `null` = 全局桶）。
  ///
  /// 前端按它把用户句写回**真正发起这一轮的会话**，而不是「现在的活动会话」。
  final String? sessionId;
}

/// 一条导演动作 cue（action_cue.payload.cues[] 的元素）。
///
/// # v1 表演字段：**只增不改**（协议 §11 / V11）
///
/// v1 给 cue 增加了三族表演字段（`field` / `x` / `y` / `z` / `id` / `at` /
/// `hold`，协议 §2.2）。它们在这里是**可选**字段：
/// [field] 缺席（null）= 旧 `preset_id` 路径，**既有 5 个字段的名字、类型与
/// 语义一字未改**；[x]/[y]/[z] 与 [hold] 缺失同样回落到旧行为。
///
/// 为什么必须在这里解析：`ActionCue` 是**封闭**类，`fromJson` 不认识的键会被
/// 直接丢掉——不接住它们，`body` / `head` cue 就到不了舞台（整条链断）。
///
/// `id` 与 [presetId] 的关系（协议 §11 / O13）：`expression` 的表情面板 id 由
/// 这条通道承载；旧路径仍用 [presetId]。
class ActionCue {
  const ActionCue({
    required this.sentenceSeq,
    required this.presetId,
    required this.intensity,
    required this.ttlMs,
    required this.priority,
    this.field,
    this.x,
    this.y,
    this.z,
    this.id,
    this.at,
    this.hold,
    this.seq,
  });

  /// 目标句序号（与 AudioEvent.sentenceSeq 同源）。
  final int sentenceSeq;
  final String presetId;
  final int intensity;
  final int ttlMs;
  final int priority;

  /// v1 三族字段之一：body / head / expression；null = 旧 preset_id 路径。
  final String? field;

  /// 归一化轴值（[-1, 1]，渲染面乘基础强度后再钳位）。
  final double? x;
  final double? y;

  /// 仅 head 允许的歪头轴；body / expression 给 z 渲染面会丢键 + warn。
  final double? z;

  /// expression 的表情面板 id（旧路径用 [presetId]）。
  final String? id;

  /// 锚点：now / seg:N / after_prev。
  final String? at;

  /// true 保持到下次指令（ttl 被忽略）；false/缺省按 ttl 到点回。
  final bool? hold;

  /// plan 内 cue 序号（从 1 起）；缺省 null（旧帧没有这个键）。
  final int? seq;

  factory ActionCue.fromJson(Map<String, Object?> j) => ActionCue(
    sentenceSeq: _int(j['sentence_seq']),
    presetId: _str(j['preset_id']) ?? '',
    intensity: _int(j['intensity']),
    ttlMs: _int(j['ttl_ms']),
    priority: _int(j['priority']),
    // v1 可选键：缺省即旧语义（V11），未知键照旧被丢弃。
    field: _str(j['field']),
    x: _doubleOrNull(j['x']),
    y: _doubleOrNull(j['y']),
    z: _doubleOrNull(j['z']),
    id: _str(j['id']),
    at: _str(j['at']),
    hold: j['hold'] is bool ? j['hold'] as bool : null,
    seq: _intOrNull(j['seq']),
  );
}

/// action_cue：导演的按句动作计划（P1-3，2026-09-16）。
///
/// **缺省忽略 = 兼容**：旧客户端不认识该 type，会落到 UnknownWsEvent 而不报错。
/// 前端按 sentence_seq 持有 cue，在该句音频**开始播放**时 applyPreset
/// （锚点选音频 first_chunk，见 PLAN 第 3.6 节）。
class ActionCueEvent extends WsEvent {
  const ActionCueEvent({
    required this.epoch,
    required this.coversUptoSeq,
    required this.cues,
    this.baseline = false,
    this.reason,
    super.seq,
    super.ts,
  });

  final int epoch;
  final int coversUptoSeq;
  final List<ActionCue> cues;

  /// **会话 baseline 的取消信号**（Gate 4 **D31**，阶段4f）：
  /// host 在新消息 / 停止时把该会话 baseline 封成**既有 `action_cue` 帧**，
  /// 附加 `baseline:true`。为 `true` 时 [cues] 是 **baseline**（不是按句计划），
  /// 消费方必须**立即应用**、**不得**装进按句计划。
  ///
  /// 缺省 `false` = 普通导演计划：语义与帧结构逐字不变（V11：只增不改）。
  final bool baseline;

  /// baseline 信号的原因（`new-message` / `stop` …；普通帧为 `null`）。
  final String? reason;

  factory ActionCueEvent.fromData(
    Map<String, Object?> data, {
    int? seq,
    String? ts,
  }) {
    final List<ActionCue> cues = <ActionCue>[];
    final Object? raw = data['cues'];
    if (raw is List) {
      for (final Object? item in raw) {
        if (item is Map) {
          cues.add(ActionCue.fromJson(Map<String, Object?>.from(item)));
        }
      }
    }
    return ActionCueEvent(
      epoch: _int(data['epoch']),
      coversUptoSeq: _int(data['covers_upto_seq']),
      cues: cues,
      // D31 可选附加键：缺省即旧语义（V11），未知键照旧被丢弃。
      baseline: data['baseline'] == true,
      reason: _str(data['reason']),
      seq: seq,
      ts: ts,
    );
  }
}

/// `audio`：base64 s16le 单声道 PCM 片（默认 20ms）。
class AudioEvent extends WsEvent {
  const AudioEvent({
    required this.epoch,
    required this.pcm,
    required this.sampleRate,
    this.start = false,
    this.end = false,
    this.volume,
    this.muted = false,
    this.sentenceSeq,
    this.wav,
    super.seq,
    super.ts,
  });

  final int epoch;
  final Uint8List pcm;
  final int sampleRate;

  /// 某一句的**首片**（2026-09-11 新契约：每句恰好一次）。
  ///
  /// **不可当攒句闸门**：旧服务端这里是**轮级**标记（`previous != token` 记账，
  /// 实测正文只有一句时收到 0 个 `start=true`）。前端的用法是防御性的——
  /// 累积中途遇到 `start` 说明上一句缺了 `end`，丢弃半截重来。见
  /// `lib/audio/sentence_assembler.dart` 头注。
  final bool start;

  /// 某一句的**末片**：前端攒句的**唯一闸门**（`end=true` → 封 WAV 去播）。
  final bool end;

  /// 服务端按本片**原始**样本算出的 RMS ∈ [0,1]（`data.volume`）。
  ///
  /// **静音时这是口型的唯一来源**：服务端静音会把 PCM 置零（谁都发不出声），
  /// 但 `volume` 仍是真实值——所以「不出声但嘴照动」。因此客户端驱动口型
  /// **优先用本字段**，只有它缺失（旧服务端）时才回退到本地 RMS。
  final double? volume;

  /// 服务端是否处于静音输出（`data.muted`，观测/诊断用）。
  final bool muted;

  /// 同一句的分片归组序号（`data.sentence_seq`，可选；从 1 严格递增）。
  ///
  /// 新旧兼容：缺字段 → `null`，前端退化为「上次封口后继续累积」，不报错。
  final int? sentenceSeq;

  /// **整句 WAV 直通**（`data.wav` base64，前向兼容钩子）。
  ///
  /// 当前服务端只发 `audio` 分片，所以恒为 `null`；将来若帧上直接带封好的
  /// 整句 WAV，前端直接拿它播、不再攒片（见 `sentence_assembler.dart`）。
  final Uint8List? wav;
}

/// 服务端 `error` 帧。
///
/// **2026-09-11 起后端真的会发这一帧了**：此前 `AppEvent` 没有错误变体，
/// 服务端投影表里也没有 `error` 分支——这个类一直存在、却永远收不到实例，
/// 所以界面上只能显示「本轮失败」而说不出原因（用户报「后端出错无具体错误
/// 代码」「前端无法知道错误信息」）。
class WsErrorEvent extends WsEvent {
  const WsErrorEvent({
    required this.code,
    required this.message,
    this.hint,
    this.stage,
    this.fatal = false,
    this.epoch,
    this.raw,
    super.seq,
    super.ts,
  });

  /// 稳定机器码（契约）：`<stage>_<suffix>`，如 `llm_upstream_401`。
  ///
  /// **永不为空**——`message`/`hint` 都可能缺省，只有它是可靠锚点。
  /// 同一个字符串也出现在后端日志里（`code=llm_upstream_401`），
  /// 用户可以直接拿它去诊断日志里搜。
  final String code;

  /// 服务端给的文案。**缺字段时为空串**（不是整帧原文）。
  ///
  /// 早先这里 `?? raw`（退回整帧 JSON），本意是「便于排查」，但 `message`
  /// 是**直接上屏**的字段——用户会看到一坨
  /// `{"type":"error","data":{"code":"llm_upstream"}}`。
  /// 整帧原文另有 [raw] 承载，排查照样拿得到。
  final String message;

  /// 服务端给的**处置提示**（如「确认 [llm] api_key_env 指向的环境变量在
  /// 后端进程环境里已设置」）。旧服务端没有这个字段 → `null`。
  final String? hint;

  /// 出错阶段：`llm` / `tts` / `decode` / `tools`（旧服务端 → `null`）。
  final String? stage;

  /// 是否致命：`false` = 已生成的语音仍会播完；`true` = 本轮立即结束。
  final bool fatal;

  /// 产生该错误的业务代次（旧服务端 → `null`）。
  ///
  /// 用来区分「当前这一轮失败」与「已经被 stop 作废的那一轮迟到的错误」。
  final int? epoch;

  /// 整帧原文（诊断用；不直接上屏）。
  final String? raw;
}

/// 把 `error` 帧拼成**给人看的一行**：`code：message（hint）`。
///
/// 为什么把 `code` 放最前：它是唯一永远在场的字段，也是与后端日志对齐的键。
/// 只有 `message` 时用户看到「上游非成功状态 401」却不知道去哪查；带上
/// `llm_upstream_401` 就能在诊断日志里精确搜到同一行。
///
/// 纯函数（无 IO），单测覆盖 `ws_frame_test.dart`。
String formatWsError({
  required String code,
  required String message,
  String? hint,
}) {
  final StringBuffer out = StringBuffer(code);
  if (message.isNotEmpty) out.write('：$message');
  if (hint != null && hint.isNotEmpty) out.write('（$hint）');
  return out.toString();
}

/// 未识别但合法的帧（前向兼容）。
class UnknownWsEvent extends WsEvent {
  const UnknownWsEvent({
    required this.type,
    required this.data,
    super.seq,
    super.ts,
  });

  final String type;
  final Map<String, Object?> data;
}

/// 把一帧原文解析成领域事件。
///
/// **永不抛异常**：坏 JSON、非对象、缺 `type`、坏 base64 一律返回 `null`
/// （由调用方丢弃）。协议层对前端是外部输入，坏一帧不该让整条事件流断掉。
///
/// **无副作用**：这里不会因为 `shutdown_ready` 去关连接——那是连接层的决定，
/// 留在 `WsClient` 里。早先把两者混在一个 `switch` 里，正是它无法被单测的原因之一。
WsEvent? parseWsFrame(String raw) {
  final Map<String, Object?> frame;
  try {
    final Object? decoded = jsonDecode(raw);
    if (decoded is! Map) return null;
    frame = Map<String, Object?>.from(decoded);
  } catch (_) {
    return null; // 坏帧：容忍
  }
  final Object? type = frame['type'];
  if (type is! String) return null;
  final Object? rawData = frame['data'];
  final Map<String, Object?> data = rawData is Map
      ? Map<String, Object?>.from(rawData)
      : const <String, Object?>{};
  // `seq` 必须走宽容解析：写成 `(frame['seq'] as num?)` 时，服务端/中间层
  // 一旦给出字符串形式的 seq（`"3"`）或任何非数字，这里就抛
  // `type 'String' is not a subtype of type 'num?'`——与「永不抛异常」的
  // 承诺直接矛盾，而且抛在**所有** type 分支的上游：一帧坏 seq 会让整个
  // 事件流断掉，不只是丢这一帧。
  final int? seq = _intOrNull(frame['seq']);
  final String? ts = frame['ts'] is String ? frame['ts'] as String : null;

  switch (type) {
    case 'subscribe_ack':
      final Object? rawTopics = data['topics'];
      final List<String> topics = rawTopics is List
          ? rawTopics.whereType<String>().toList()
          : const <String>[];
      return SubscribeAckEvent(topics: topics, seq: seq, ts: ts);

    case 'heartbeat':
      return HeartbeatEvent(seq: seq, ts: ts);

    case 'turn_state':
      return TurnStateEvent(
        epoch: _int(data['epoch']),
        status: _str(data['status']) ?? 'unknown',
        seq: seq,
        ts: ts,
      );

    case 'runtime_status':
      return RuntimeStatusEvent(
        event: _str(data['event']) ?? 'unknown',
        epoch: _intOrNull(data['epoch']),
        seq: seq,
        ts: ts,
      );

    case 'text_delta':
      return TextDeltaEvent(
        spokenOnly: data['spoken_only'] == true,
        epoch: _intOrNull(data['epoch']),
        text: _str(data['text']),
        completed: data['completed'] is bool ? data['completed'] as bool : null,
        sentenceSeq: _intOrNull(data['sentence_seq']),
        seq: seq,
        ts: ts,
      );

    case 'reasoning_delta':
      // 未知 type 在旧客户端被忽略，所以这是向后兼容的新增帧。
      return ReasoningDeltaEvent(
        epoch: _intOrNull(data['epoch']),
        text: _str(data['text']),
        seq: seq,
        ts: ts,
      );

    case 'action_cue':
      return ActionCueEvent.fromData(data, seq: seq, ts: ts);

    case 'text_fallback':
      // 未知 type 在旧客户端被忽略，所以这是向后兼容的新增帧。
      return TextFallbackEvent(
        epoch: _intOrNull(data['epoch']),
        text: _str(data['text']),
        seq: seq,
        ts: ts,
      );

    case 'user_line':
      // 同 reasoning_delta / text_fallback：新增 type，旧客户端忽略 = 兼容。
      // session_id 是 2026-11-18（#19）新增的**可选**字段：缺失 = 旧服务端 /
      // 全局桶，调用方回落活动会话（与缺 epoch 的宽容口径一致）。
      return UserLineEvent(
        epoch: _int(data['epoch']),
        text: _str(data['text']),
        sessionId: _str(data['session_id']),
        seq: seq,
        ts: ts,
      );

    case 'audio':
      final String? encoded = _str(data['audio']);
      // 前向兼容的可选字段：`wav`（整句封好的 WAV，直通播放）——将来服务端
      // 只带 `wav` 不带 `audio` 分片时，这一帧仍然可用。
      final String? rawWav = _str(data['wav']);
      final bool hasWav = rawWav != null && rawWav.isNotEmpty;
      if (encoded == null && !hasWav) return null; // 没有音频体：丢弃
      try {
        Uint8List? wav;
        if (hasWav) {
          try {
            wav = base64Decode(rawWav);
          } catch (_) {
            wav = null; // 坏 wav：当作没有，仍按分片处理
          }
        }
        return AudioEvent(
          epoch: _int(data['epoch']),
          pcm: encoded == null ? Uint8List(0) : base64Decode(encoded),
          sampleRate: _intOrNull(data['sample_rate']) ?? 24000,
          start: data['start'] == true,
          end: data['end'] == true,
          volume: _doubleOrNull(data['volume']),
          muted: data['muted'] == true,
          // 可选字段：缺失 → null，前端退化为「上次封口后继续累积」，不报错。
          sentenceSeq: _intOrNull(data['sentence_seq']),
          wav: wav,
          seq: seq,
          ts: ts,
        );
      } catch (_) {
        return null; // 坏 base64：丢弃该帧
      }

    case 'error':
      return WsErrorEvent(
        code: _str(data['code']) ?? 'error',
        // 缺 message = 空串（调用方回落到 code 上屏）；整帧原文进 [raw]。
        message: _str(data['message']) ?? '',
        // 2026-09-11 新增字段；旧服务端缺省 → null（前向兼容）。
        hint: _str(data['hint']),
        stage: _str(data['stage']),
        fatal: data['fatal'] == true,
        epoch: _intOrNull(data['epoch']),
        raw: raw,
        seq: seq,
        ts: ts,
      );

    default:
      return UnknownWsEvent(type: type, data: data, seq: seq, ts: ts);
  }
}

/// 首次重连的延迟（毫秒）。
const int kBackoffStartMs = 1000;

/// 重连延迟上限（毫秒）。
const int kBackoffMaxMs = 30000;

/// 第 [attempt] 次重连（0 起）的延迟：`min(1000 × 2^attempt, 30000)`。
///
/// 抽成纯函数的理由：原实现把 `_backoffMs` 的自增藏在一个 `void` 方法里，
/// 「1s→2s→4s→8s→16s→30s 上限」这条**对外承诺**没有任何测试守。
/// 现在它是可枚举的算术。
///
/// 负数/异常输入按第 0 次处理（不抛）；[attempt] 大到会溢出时直接给上限。
Duration backoffForAttempt(int attempt) {
  if (attempt <= 0) return const Duration(milliseconds: kBackoffStartMs);
  if (attempt > 20) return const Duration(milliseconds: kBackoffMaxMs);
  final int ms = kBackoffStartMs << attempt; // 1000 * 2^attempt
  return Duration(milliseconds: ms > kBackoffMaxMs ? kBackoffMaxMs : ms);
}

int? _intOrNull(Object? value) {
  if (value is num) return value.toInt();
  if (value is String) return int.tryParse(value);
  return null;
}

int _int(Object? value) => _intOrNull(value) ?? 0;

/// 宽容地解析 `double`（JSON 整数/浮点/字符串都可）。
///
/// 非有限值一律返回 `null`——调用方据此回退到本地计算，而不是拿 NaN 去驱动口型。
double? _doubleOrNull(Object? value) {
  final num? raw = switch (value) {
    num n => n,
    String s => num.tryParse(s),
    _ => null,
  };
  if (raw == null) return null;
  final double d = raw.toDouble();
  return d.isFinite ? d : null;
}

String? _str(Object? value) => value is String ? value : null;
