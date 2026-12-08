import 'dart:async';

import 'package:flutter/foundation.dart' show mapEquals, visibleForTesting;
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';

import '../design/tokens.dart';
import '../settings/preset_labels.dart';
import '../ui/soft_motion.dart';
import '../ui/theme.dart';
import 'director_cue_plan.dart';
import 'live2d_bridge.dart';
import 'live2d_host_desktop.dart' as host;
import 'live2d_transport.dart';
import 'preset_status.dart';
import 'render_events.dart';

/// [PresetStatus] 的**唯一真源**已搬到 `preset_status.dart`（阶段4d）：
/// 它现在是「渲染面 ack 的显示快照」，不是本地计时器。这里 re-export，
/// 既有调用方（`settings/sections/dev_tools_section.dart` 等）一行都不用改。
export 'preset_status.dart' show PresetStatus;

/// 动作强度出厂常量与导演按句 cue 计划：**唯一真源已搬到
/// `director_cue_plan.dart`**（0.3.10 拆分，与 `PresetStatus` 同一条先例）。
/// 这里 re-export，既有调用方 `import 'live2d/live2d_stage.dart'` 一行都不用改。
export 'director_cue_plan.dart'
    show DirectorCuePlan, kDefaultPresetIntensity, kDefaultExpressionIntensity;

/// Live2D 舞台：持有 [Live2DBridge]，对外暴露口型与外观同步入口。
class Live2DStage extends StatefulWidget {
  const Live2DStage({
    super.key,
    this.model,
    this.desktopPort,
    this.transparentBackdrop = false,
    this.showFps = true,
    this.allowDragZoom = true,
    this.onFpsChanged,
    this.scale = 1.0,
    this.dark = true,
    this.stageColor,
    this.stageImage,
    this.actionScales,
    this.presetLabels = PresetLabelTable.empty,
    this.tier,
    this.onError,
    this.onReady,
    this.onPhaseChanged,
    this.onProgress,
    this.onAck,
    this.onRenderEvent,
    this.onModelLoaded,
    this.onModelSwapped,
    this.onModelSwapFailed,
    this.onStageNotice,
  });

  /// 可选：渲染面模型路径（缺省由渲染端决定）。
  ///
  /// 这个字段变化时（例如刷新后 `app/status.active_model_url` 恢复、或
  /// 用户 activate 后宿主 setState），[Live2DStageState.didUpdateWidget]
  /// 会走热换并等**匹配 URL 的 loaded**；不会重载 iframe。
  final String? model;
  final int? desktopPort;
  // Desktop may paint a backdrop outside the zoomable frame surface.
  final bool transparentBackdrop;
  final bool showFps;
  final bool allowDragZoom;
  final ValueChanged<int?>? onFpsChanged;
  final double scale;
  final bool dark;

  /// 舞台纯色底（`#RRGGBB`）。**这是四套主题的舞台底真正生效的地方**。
  ///
  /// `null` = 不指定，渲染面按 [dark] 用历史默认色（`#101418` / `#e8ecf1`）。
  final String? stageColor;

  /// 自定义舞台背景图（dataURL）。`null` = 只有纯色底。
  ///
  /// **为什么舞台自己持这个值**：`stage-bg` 是独立于 `sync` 的通道，
  /// 而 iframe 是**可重建**的（首帧前入队、错误后 retry、热更新重挂）。
  /// 只在「偏好变化」时发一次的旧实现，会在「iframe 还没就绪」与「重建」
  /// 两种情况下把图丢掉——那正是 Win 侧换背景图失败的现场。
  /// 现在 `_attach` 每次挂桥都重发一次，与 `stageColor` 同一条纪律。
  final String? stageImage;

  /// 动作幅度倍率（`{head, body, expression}`，2026-09-16）。
  ///
  /// `null` = 不下发，渲染面用自己的出厂默认（0.75 / 0.80 / 1.0）。
  ///
  /// 值来自宿主算出的**当前有效值**（`ActionScalesSyncer.active()`：
  /// 临时覆盖 > 草稿 > 磁盘值）。它是 iframe 重建 / 重挂后的**自愈快照**——
  /// 舞台在 [_attach]（首帧 / retry 重挂）与 [didUpdateWidget]（值变化）时
  /// 用 [Live2DStageState] 的 `sendSync(actionScales: …)` 补发。
  /// 那是**唯一**的直发点；宿主侧的临时覆盖只经 syncer 这一个出口。
  final Map<String, double>? actionScales;

  /// 预设 id → 展示信息（**显示用**：倒计时 ttl 的通道判据）。
  ///
  /// 缺省空表 = 回落 [kExpressionPresetIds]（**不删那份常量**——它是取不到
  /// 标签表时的兜底，见 `settings/preset_labels.dart`）。
  final PresetLabelTable presetLabels;

  final int? tier;

  /// 渲染面阶段变化（宿主据此刷新覆盖层与舞台语义）。
  ///
  /// 没有它的话，宿主拿不到阶段变化：`Live2DStage` 内部 `setState` 只重建自己，
  /// 父级不会跟着重建，于是 `StageHost` 的加载覆盖层会**永远停在 loading**。
  final void Function(Live2DBridgePhase phase)? onPhaseChanged;

  /// 渲染面**加载进度**变化（0..1，`null` = 还不知道）。
  ///
  /// 为什么需要这条通路（2026-10-01，F-0001-4 / F-0010-2）：进度显示在
  /// `StageHost` 的加载幕布里，而那份 `progress` 是**宿主 build 时的快照**
  /// （`main.dart` 现读 `stageKey.currentState?.bridge?.progress`）。
  /// 桥每发一帧 progress 都会 `notifyListeners()`，但宿主不是订阅者——
  /// 它只在**自己**重建时才重新读一次。于是「模型加载中… 40%」会在整段
  /// 加载过程里冻住不动（FPS 徽标也曾同理）。
  ///
  /// 有了这条回调，宿主用**最小重建面**接上即可：值真的变了才 `setState`
  /// 一个 `double?` 字段（见 [onPhaseChanged] 的同款接法），整棵壳不参与。
  ///
  /// **只在值变化时触发**：加载期间进度帧可能很密，同值重复回调会把宿主
  /// 拖进无谓重建。`null → 0.0` 算变化（进度刚开始也是新事实）。
  final ValueChanged<double?>? onProgress;

  /// 错误回调（宿主可用于日志或全局提示）。
  final ValueChanged<String>? onError;

  /// 每收到一条**新的** `stage-ack` 回调一次。
  ///
  /// 宿主用它把「渲染面实际生效的缩放」显示出来。缺了它，舞台角标的百分比
  /// 只能等用户按一次放大/缩小才有值——首屏会一直显示一个「—」，
  /// 看起来像坏了（2026-09-11 在真浏览器里就是这么显示的）。
  final ValueChanged<StageAckEvent>? onAck;

  /// 渲染面**事件级 ack**（协议 §7：四条 ack + `segment-ended`，O13 冻结名）。
  ///
  /// 宿主用它把事件**汇入日志文本喂导演**（§7.3）。前端**不**据此维护镜像
  /// 状态、也不做每帧状态流（V8）——[Live2DStageState.presetStatus] 那份显示
  /// 快照是唯一例外，且它同样只由 ack 驱动。
  final ValueChanged<RenderEvent>? onRenderEvent;

  /// 渲染面**每采纳一次** `loaded` 就回调一次（0.3.6 T2）：带 `model_id` /
  /// `model_epoch` / `field_map`。
  ///
  /// 与 [onModelSwapped] 的分工：这条在**首次装载**时也触发（宿主要把当前
  /// 模型身份显示到开发面）；后者只在**换模成功**时触发（要清计划、重绑幅度）。
  /// 只做展示 / 记账，不据此改变舞台行为。
  final ValueChanged<ModelLoadedInfo>? onModelLoaded;

  /// 换模**成功**回调（0.3.6 T2）：渲染面回了匹配 URL 的 `loaded`，且新
  /// `model_epoch` 已在本桥采纳。
  ///
  /// 宿主此时必须做两件事（见 `main.dart`）：清导演按句计划（旧 cue 不得落到
  /// 新模型）、按新 `model_id` 重设动作幅度上下文并补发一次有效值。
  /// 舞台自己已经做了另一半：清 [Live2DStageState.presetStatus] 显示快照 +
  /// 对新模型下发一次 `preset none`（两槽放回）。
  ///
  /// **失败不回调**（换模失败不换 epoch、不清计划、旧模型旧 cue 全不动）。
  final ValueChanged<ModelLoadedInfo>? onModelSwapped;

  /// 热换失败回调（0.3.5）：`didUpdateWidget` 自动换模失败时调用。
  ///
  /// 失败**保留旧模型**（wasm 侧已回滚），宿主据此显示错误并提供重试；
  /// 这里不把整个舞台打成 error，否则用户会失去仍在正常显示的旧皮套。
  final ValueChanged<String>? onModelSwapFailed;

  /// 舞台提示变化（无模型 / active 文件缺失等**非错误**状态；`null` = 清除）。
  ///
  /// 与 [onError] 分开：无模型不是故障，不能画成「模型加载失败」；宿主把它
  /// 显示成一条可操作提示，聊天/音频/Mod 照常。只在值变化时回调。
  final ValueChanged<String?>? onStageNotice;

  /// 渲染面就绪回调（**每次**进入 ready 都触发，含错误后 [Live2DStageState.retry]
  /// 重建 iframe）。
  ///
  /// 宿主用它把显示偏好（缩放/口型灵敏度）在就绪后补发一次——首次挂载时桥还在
  /// loading，过早 `sync` 只能入队；重建 iframe 后队列已随旧桥销毁。
  final VoidCallback? onReady;

  @override
  State<Live2DStage> createState() => Live2DStageState();
}

/// 公开 State：宿主用 `GlobalKey<Live2DStageState>` 调 [setMouth] / [sync]。
class Live2DStageState extends State<Live2DStage>
    with SingleTickerProviderStateMixin {
  Live2DBridge? _bridge;
  String? _hostError;
  double? _viewScale;
  Offset _viewOffset = Offset.zero;
  double get viewScale => _viewScale ?? widget.scale;

  /// 正在等回执的换模 URL（0.3.5）：`didUpdateWidget` 用它避免和
  /// `_activateModel` 的显式 `swapModel` 重复发同一帧。
  String? _pendingSwapUrl;

  /// 最近一条渲染面回执。**收到它才说明渲染面真的应用了**——
  /// 收条之前不得提示「已生效」（R2 的规矩）。
  StageAckEvent? _lastAck;
  Live2DBridgePhase? _lastReportedPhase;
  double? _lastReportedProgress;
  String? _lastReportedNotice;
  int _generation = 0;
  bool _readyNotified = false;

  /// 上一次 build 时读到的「就绪态」。**build 真的读了它**（角标显隐），
  /// 所以它变了才 setState；progress / fps / ack 这些数值类派生值不再
  /// 让整棵舞台重建（2026-10-01，F-0010-2）。
  bool _lastBuiltReady = false;

  /// 「动作调试」的显示快照（阶段4d 起**只由渲染面 ack 驱动**）。
  ///
  /// **没有本地计时器、没有本地推演**：快照在收到 `preset-applied` 时生成、
  /// 收到 `preset-replaced` / `preset-expired` / `preset-dropped` 时清空
  /// （见 [presetStatusUpdateFor]）。权威在渲染面，前端只是把回执显示出来。
  final ValueNotifier<PresetStatus?> presetStatus =
      ValueNotifier<PresetStatus?>(null);

  /// 渲染面事件订阅（每次 [_attach] 重新挂；随旧桥一起取消）。
  StreamSubscription<RenderEvent>? _renderSubscription;

  /// `loaded` 身份订阅（0.3.6 T2；每次 [_attach] 重新挂；随旧桥一起取消）。
  StreamSubscription<ModelLoadedInfo>? _modelLoadedSubscription;

  /// ── 舞台底的**插值**（2026-09-11，P1-3） ──
  ///
  /// 问题：切主题时 `MaterialApp` 会用 200 ms 把整套配色**插值**过去，
  /// 而舞台底是渲染面（iframe）自己画的——它只认一个终色。于是切的那一瞬间
  /// 界面在渐变、舞台已经跳到终色，看起来像「舞台先闪了一下」。
  ///
  /// 做法：舞台自己跑一条**同样 200 ms** 的动画（`AppDurations.base` 正是
  /// `MaterialApp` 的 `kThemeAnimationDuration`），每一帧把插值出来的颜色
  /// 拼成 `#rrggbb` 发给渲染面。观感上两边就是一起变的。
  ///
  /// 代价是这 200 ms 内会多发十几条 `sync`。可以接受：`sync` 是幂等的状态帧，
  /// 桥会把它们按序 flush；渲染面只认最后一个。
  late final AnimationController _stageColorMotion;

  /// 动画起点（当前屏幕上那个颜色）。首帧没有起点，直接就位。
  Color? _stageColorFrom;
  Color? _stageColorTo;

  /// 当前应当显示在舞台上的底色。
  Color? get _displayedStageColor {
    final Color? to = _stageColorTo;
    if (to == null) return null;
    final Color? from = _stageColorFrom;
    if (from == null) return to;
    return Color.lerp(from, to, _stageColorMotion.value);
  }

  /// 当前消息桥（未挂载时为 `null`）。
  Live2DBridge? get bridge => _bridge;

  Live2DBridgePhase get phase => _bridge?.phase ?? Live2DBridgePhase.loading;

  String? get errorMessage => _hostError ?? _bridge?.errorMessage;

  @override
  void initState() {
    super.initState();
    _stageColorTo = parseStageColorCss(widget.stageColor);
    _stageColorMotion = AnimationController(
      vsync: this,
      // 初值是 `Duration.zero`：真正生效的时长在 `didUpdateWidget` 里经
      // `appMotion(context, …)` 设好再 `forward()`（那里才有 context，
      // 也才过得了「减少动画」这道闸门）。构造处的时长从不用来跑动画。
      duration: Duration.zero,
      // 初值 1：首帧不播动画（页面第一次出现时不该有底色渐变）。
      value: 1,
    )..addListener(_pushStageColor);
  }

  @override
  void didUpdateWidget(Live2DStage oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.scale != widget.scale) _viewScale = null;
    // 模型是独立通道（0.3.5）：父级换了 model（activate / app/status 恢复）
    // 就热换，**不重载 iframe**。显式 swapModel 已占住同一 URL 时不重复发。
    final String? nextModel = widget.model;
    if (nextModel != null &&
        nextModel.isNotEmpty &&
        nextModel != oldWidget.model &&
        _pendingSwapUrl != nextModel) {
      unawaited(_swapFromWidget(nextModel));
    }
    // 背景图是独立通道：先处理它，**不能**因为底色没变就被下面的 return 跳过。
    if (widget.stageImage != oldWidget.stageImage) {
      unawaited(
        _bridge?.sendStageBg(widget.stageImage) ?? Future<void>.value(),
      );
    }
    // 动作幅度是独立字段：也要在变化时补发（不能因为底色没变被 return 跳过）。
    if (!mapEquals(widget.actionScales, oldWidget.actionScales)) {
      _bridge?.sendSync(actionScales: widget.actionScales);
    }
    if (widget.stageColor == oldWidget.stageColor) return;
    final Color? next = parseStageColorCss(widget.stageColor);
    // 从**当前显示值**续接，而不是从旧终值——连续切两次主题时不会跳回去。
    _stageColorFrom = _displayedStageColor;
    _stageColorTo = next;
    if (_stageColorFrom == null || next == null) {
      // 拿不到起点或终点（例如 `null` = 交给渲染面按 dark 决定）→ 直接就位。
      _stageColorMotion.value = 1;
      _pushStageColor();
      return;
    }
    _stageColorMotion
      ..duration = appMotion(context, AppDurations.base)
      ..forward(from: 0);
  }

  void _pushStageColor() {
    final Color? color = _displayedStageColor;
    if (color == null) return;
    _bridge?.sendSync(stageColor: stageColorCss(color));
  }

  @override
  void dispose() {
    unawaited(_renderSubscription?.cancel());
    unawaited(_modelLoadedSubscription?.cancel());
    presetStatus.dispose();
    _stageColorMotion.dispose();
    final bridge = _bridge;
    if (bridge != null) {
      bridge.removeListener(_onBridgeChanged);
      bridge.fpsListenable.removeListener(_onFpsChanged);
      bridge.dispose();
    }
    super.dispose();
  }

  void _onFpsChanged() => widget.onFpsChanged?.call(_bridge?.fps);

  void _onBridgeChanged() {
    if (!mounted) return;
    // ── 重建面收窄（2026-10-01，F-0010-2）──
    //
    // 从前这个方法末尾无条件 `setState(() {})`：桥上**任何**一条通知
    // （每秒一帧 fps、加载期每一帧 progress、每一条 ack）都把整棵舞台
    // 重建一遍，连平台视图那一层一起。现在：
    //   · 阶段 / 就绪态变了 → setState（build 读它们决定角标显隐）；
    //   · progress    → 经 [Live2DStage.onProgress] 交给宿主（宿主只
    //                   setState 一个 double? 字段）；
    //   · fps         → 角标自己订阅 `bridge.fpsListenable`（见 `_FpsBadge`）。
    bool needsBuild = false;
    // 阶段变化先报给宿主（覆盖层/语义都靠它）。
    final phase = _bridge?.phase;
    if (phase != null && phase != _lastReportedPhase) {
      _lastReportedPhase = phase;
      widget.onPhaseChanged?.call(phase);
      needsBuild = true;
    }
    // 舞台提示（无模型 / 文件缺失）→ 宿主；与错误态分开，不改覆盖层语义。
    final notice = _bridge?.stageNotice;
    if (notice != _lastReportedNotice) {
      _lastReportedNotice = notice;
      widget.onStageNotice?.call(notice);
    }
    final progress = _bridge?.progress;
    if (progress != _lastReportedProgress) {
      _lastReportedProgress = progress;
      // 同值不回调：加载期的进度帧可能很密，重复回调 = 宿主拆房重建。
      widget.onProgress?.call(progress);
    }
    final error = _bridge?.errorMessage;
    if (error != null && _bridge?.phase == Live2DBridgePhase.error) {
      widget.onError?.call(error);
    }
    // 新回执 → 上报宿主（缩放百分比要从**渲染面**的真值来，不能猜）。
    final ack = _bridge?.lastAck;
    if (ack != null && !identical(ack, _lastAck)) {
      _lastAck = ack;
      widget.onAck?.call(ack);
    }
    // 进入 ready 时通知一次（离开 ready 后允许再次通知，覆盖 retry/重建）。
    final ready = _bridge?.isReady ?? false;
    if (ready && !_readyNotified) {
      _readyNotified = true;
      widget.onReady?.call();
    } else if (!ready) {
      _readyNotified = false;
    }
    if (ready != _lastBuiltReady) {
      _lastBuiltReady = ready;
      needsBuild = true;
    }
    if (needsBuild) setState(() {});
  }

  /// **仅测试**：VM 下 `buildLive2DHost` 解析到 `live2d_host_desktop.dart`
  /// （M2 Step2 的桌面帧通道）。没有 `LIVE2D_AI_PORT` 时它**不发起网络连接**，
  /// 只画「未连接宿主」占位，也**从不回调** `onTransport`（帧通道不是 JSON
  /// 通道，见该文件与 `test/asset_guard_preset_dispatch_test.dart` 的取证）⇒
  /// 挂上去的舞台 `_bridge` 恒为 null，「progress/fps 通知 → 重建 / 回调」
  /// 这条链在 `flutter test` 里一行都驱动不了。
  ///
  /// 这条口子只做一件事：让 widget 测试能挂一个 fake transport。生产路径
  /// （`buildLive2DHost(onTransport: _attach)`）一个字都不用改。
  @visibleForTesting
  void debugAttachTransport(Live2DTransport transport) => _attach(transport);

  void _attach(Live2DTransport transport) {
    if (!mounted) {
      unawaited(transport.dispose());
      return;
    }
    final previous = _bridge;
    if (previous != null) {
      previous.removeListener(_onBridgeChanged);
      previous.fpsListenable.removeListener(_onFpsChanged);
      previous.dispose();
    }
    unawaited(_renderSubscription?.cancel());
    unawaited(_modelLoadedSubscription?.cancel());
    final bridge = Live2DBridge(transport)..addListener(_onBridgeChanged);
    _renderSubscription = bridge.renderEvents.listen(_onRenderEvent);
    _modelLoadedSubscription = bridge.modelLoadedEvents.listen(_onModelLoaded);
    _bridge = bridge;
    bridge.fpsListenable.addListener(_onFpsChanged);
    _onFpsChanged();
    setState(() {});
    bridge.start();
    // ready 前会入队，ready 后按序 flush。
    bridge.sendSync(
      model: widget.model,
      scale: widget.scale,
      dark: widget.dark,
      stageColor: widget.stageColor,
      actionScales: widget.actionScales,
      tier: widget.tier,
    );
    // 首帧 / 重建 iframe 后**补发背景图**（sync 不带 stage-bg 通道）。
    unawaited(bridge.sendStageBg(widget.stageImage));
  }

  /// 渲染面事件级 ack → ①宿主（导演日志）②调试面板的显示快照。
  ///
  /// **这里没有任何本地计时器 / 本地推演**：快照的生成与清空都由 ack 事件
  /// 触发（阶段4d 删掉了 v0 那条 200ms 猜剩余时长的 Timer.periodic）。
  void _onRenderEvent(RenderEvent event) {
    if (!mounted) return;
    widget.onRenderEvent?.call(event);
    final PresetStatusUpdate update = presetStatusUpdateFor(
      event,
      DateTime.now(),
    );
    switch (update.action) {
      case PresetStatusAction.set:
        presetStatus.value = update.status;
      case PresetStatusAction.clear:
        presetStatus.value = null;
      case PresetStatusAction.ignore:
        break;
    }
  }

  void _handleHostError(String message) {
    if (!mounted) return;
    setState(() => _hostError = message);
    widget.onError?.call(message);
  }

  /// 最近一条 `stage-ack`。
  StageAckEvent? get lastAck => _lastAck;

  /// 心跳：把桥上的回执抄一份到 State 上，便于宿主同步读取。
  void _captureAck() {
    final ack = _bridge?.lastAck;
    if (ack != null && !identical(ack, _lastAck)) _lastAck = ack;
  }

  /// 实时口型（0..1），由音频 RMS 包络驱动。
  void setMouth(double level) => _bridge?.sendMouth(level);

  /// 协议 v1 `preset`：把表演指令交给渲染面（导演 / 开发工具「动作调试」共用）。
  ///
  /// # 旧路径（缺 [field]）语义**逐字不变**
  ///
  /// - `id` 为空串 = 本轮不动（不发）；
  /// - `id == 'none'` = 立即撤销（渲染面把两槽翻成 `Revoke`）。
  ///
  /// # v1 路径（带 [field]）
  ///
  /// `field` ∈ `body` / `head` / `expression` 时走字段化通道：`x` / `y` /
  /// `z`、`hold`、`at` 与 `seq` 原样透传（渲染面按协议 §4 合成）。此时 `id`
  /// 只对 `expression` 有意义（表情面板 id），`body` / `head` 允许为空。
  ///
  /// `intensity` 缺省 [kDefaultPresetIntensity]（1.2，肉眼明显）；渲染面钳位
  /// `[0, 3]`，非法值等同缺省。调试面板的滑条直接把它透传过去。
  ///
  /// **本地不再记录「还剩多久」**（阶段4d）：没有计时器、没有 ttl 推演——
  /// 显示快照 [presetStatus] 只由渲染面 ack 生成（[presetStatusUpdateFor]），
  /// 这里只把 `ttlMs` 透传给渲染面。
  Future<void> applyPreset(
    String id, {
    String source = 'ui',
    double intensity = kDefaultPresetIntensity,
    double? ttlMs,
    String? field,
    double? x,
    double? y,
    double? z,
    bool? hold,
    String? at,
    int? seq,
    int? epoch,
    int? sentenceSeq,
    int? modelEpoch,
  }) async {
    final bool hasField = field != null && field.isNotEmpty;
    if (!hasField && id.isEmpty) return; // 旧语义：空串 = 本轮不动
    await _bridge?.sendPreset(
      id,
      source: source,
      intensity: intensity,
      ttlMs: ttlMs,
      field: field,
      x: x,
      y: y,
      z: z,
      hold: hold,
      at: at,
      seq: seq,
      epoch: epoch,
      sentenceSeq: sentenceSeq,
      // 缺省 = 桥自动带上「当前已知的 model_epoch」（0.3.6 T2，见
      // Live2DBridge.sendPreset）；只有测试 / 特殊诊断才显式传。
      modelEpoch: modelEpoch,
    );
  }

  /// 协议 v1 `stage-clock`：把音频播放时钟下发渲染面（协议 §6.5 / O13）。
  ///
  /// 节拍由 [AudioPlayer] 的 30ms ticker 提供（`audio.stageClock` 流），这里只
  /// 转发；窗口未就绪时桥会入队（与其它下行消息同一条路径）。
  void sendStageClock({int? seg, required int posMs, required bool playing}) {
    unawaited(
      _bridge?.sendStageClock(seg: seg, posMs: posMs, playing: playing),
    );
  }

  /// 协议 v1 stage-zoom（in / out / reset）。
  ///
  /// 渲染面自己算缩放（±10%，clamp 0.5..2.0），所以**不发数值**；
  /// 应用后的真值从 [lastAck] 取（`scale`/`offsetX`/`offsetY`）。
  Future<void> sendStageZoom(String dir) async {
    if (widget.desktopPort == null) {
      await _bridge?.sendStageZoom(dir);
      _captureAck();
      return;
    }
    if (!widget.allowDragZoom || !mounted) return;
    setState(() {
      _viewScale = switch (dir) {
        'in' => (viewScale * 1.1).clamp(0.5, 2.0),
        'out' => (viewScale / 1.1).clamp(0.5, 2.0),
        _ => 1.0,
      };
      if (dir == 'reset') _viewOffset = Offset.zero;
    });
    widget.onAck?.call(
      StageAckEvent(applied: true, msgType: 'stage-zoom', scale: viewScale),
    );
  }

  /// 协议 v1 `stage-bg`（dataURL；`null` = 清除）。
  Future<void> sendStageBg(String? dataUrl) async {
    if (widget.desktopPort != null) return;
    await _bridge?.sendStageBg(dataUrl);
    _captureAck();
  }

  /// 协议 v1 `sync` 换模型，并**等到渲染面回执**才返回（R2 规矩）。
  ///
  /// 实现委托给 [`Live2DBridge.swapModel`]（协议层负责「发 sync 并等 loaded」）；
  /// 这里只处理「桥还没挂上」的情况。
  ///
  /// 返回 `true` = 渲染面确认真的换了；`false` = 没换成（超时 / 报错 / 回执报的是
  /// 别的 url）。调用方拿 `false` 时应如实说「已登记，但舞台未确认」。
  Future<bool> swapModel(
    String url, {
    Duration timeout = const Duration(seconds: 15),
  }) async {
    final Live2DBridge? bridge = _bridge;
    if (bridge == null) return false;
    _pendingSwapUrl = url;
    try {
      final bool swapped = await bridge.swapModel(url, timeout: timeout);
      // 换模**成功**才重绑（0.3.6 T2）：清显示快照 → 通知宿主清计划 / 重设
      // 幅度上下文 → 对新模型下发一次「preset none」（两槽放回）。
      // 失败路径什么都不做：不换 epoch、不清计划、旧模型与旧 cue 全不动。
      if (swapped) await _afterModelSwapped();
      return swapped;
    } finally {
      if (_pendingSwapUrl == url) _pendingSwapUrl = null;
    }
  }

  /// 渲染面采纳了一次 loaded（含**首次装载**）：把身份交给宿主显示 / 记账
  /// （0.3.6 T2）。不改任何舞台行为——换模的副作用在 [_afterModelSwapped]。
  void _onModelLoaded(ModelLoadedInfo info) {
    if (!mounted) return;
    widget.onModelLoaded?.call(info);
  }

  /// 换模成功后的**本侧**重绑（0.3.6 T2）。
  ///
  /// 顺序刻意如此：
  /// 1. 清 [presetStatus] 显示快照——旧模型 ack 的「还剩多久」不属于新模型；
  /// 2. **同步**通知宿主：清 [DirectorCuePlan]（旧 cue 绝不落到新模型）+
  ///    按新 model_id 重设 ActionScalesSyncer 上下文并 force 补发；
  /// 3. 对新模型下发一次 preset none（两槽放回）。桥会自动带上刚采纳的
  ///    model_epoch——若这一帧迟到，渲染面按旧 epoch Ignore，也不会串模型。
  Future<void> _afterModelSwapped() async {
    presetStatus.value = null;
    final ModelLoadedInfo? info = _bridge?.lastLoaded;
    if (info != null) widget.onModelSwapped?.call(info);
    await applyPreset('none', source: 'swap');
  }

  /// `didUpdateWidget` 触发的后台热换：失败只上报，不打断旧模型。
  Future<void> _swapFromWidget(String url) async {
    // 桥还没挂上：`_attach` 会用 widget.model 作为首帧 sync，不需要额外换模，
    // 更不能把「还没开始」误报成失败。
    if (_bridge == null) return;
    final bool ok = await swapModel(url);
    if (!mounted || ok) return;
    final String? detail = _bridge?.lastSwapError;
    widget.onModelSwapFailed?.call(
      detail == null || detail.isEmpty
          ? '舞台未能确认加载 $url（旧模型仍保留，可重试）'
          : '舞台未能确认加载 $url：$detail（旧模型仍保留，可重试）',
    );
  }

  /// 下发动作幅度倍率（`sync.actionScales`，三项都必须有限）。
  ///
  /// 与 [sync] 分开是为了让「当前该用哪组倍率」只由宿主一份逻辑决定
  /// （草稿优先的即时预览，见 `app/shell_prefs.dart`），渲染面只收结果。
  /// 非有限值 / 不是三项 → 静默不发（宁可不发，也不下发一个污染舞台的快照）。
  void applyActionScales(Map<String, double> scales) {
    if (scales.length != 3) return;
    if (!scales.values.every((double v) => v.isFinite)) return;
    _bridge?.sendSync(actionScales: scales);
  }

  /// 同步舞台外观（协议 v1 `sync`）。
  void sync({
    String? model,
    double? scale,
    bool? dark,
    String? stageColor,
    int? tier,
    bool? clickEnabled,
    bool? paused,
    bool? lipSync,
    bool? idleEnabled,
    double? mouthSensitivity,
    Map<String, double>? actionScales,
  }) {
    _bridge?.sendSync(
      model: model,
      scale: scale,
      dark: dark,
      stageColor: stageColor,
      tier: tier,
      clickEnabled: clickEnabled,
      paused: paused,
      lipSync: lipSync,
      idleEnabled: idleEnabled,
      mouthSensitivity: mouthSensitivity,
      actionScales: actionScales,
    );
  }

  /// 错误后重建 iframe（也适用于渲染端热更新后的重试）。
  /// 「重试」：重建 iframe（并重置错误态）。
  ///
  /// 宿主只需要 `GlobalKey<Live2DStageState>.currentState?.retry()`，
  /// 不必知道舞台内部是怎么重挂的。
  void retry() {
    final previous = _bridge;
    _bridge = null;
    unawaited(_renderSubscription?.cancel());
    unawaited(_modelLoadedSubscription?.cancel());
    if (previous != null) {
      previous.removeListener(_onBridgeChanged);
      unawaited(previous.destroy());
    }
    _hostError = null;
    // 重建后要**重新上报**阶段（否则宿主停在旧的 error 覆盖层上）。
    _lastReportedPhase = null;
    setState(() => _generation++);
  }

  @override
  Widget build(BuildContext context) {
    final bridge = _bridge;
    final surface = host.buildLive2DHost(
      desktopPort: widget.desktopPort,
      key: ValueKey<int>(_generation),
      onTransport: _attach,
      onError: _handleHostError,
    );
    final draggable = widget.allowDragZoom && (bridge?.modelLoaded ?? false);
    return Stack(
      fit: StackFit.expand,
      children: <Widget>[
        // 舞台底有两层真相：渲染面画的那层（iframe 里 canvas 的
        // `background-color`）与**这一层**（iframe 还没加载完、或渲染面
        // 拒绝了这个颜色时的兜底面）。两层必须同时变，否则会看到
        // 「底下的面已经到终色、上面的 iframe 还在旧色」。
        // 所以这里也读同一个插值值（P1-3）。
        if (!widget.transparentBackdrop)
          AnimatedBuilder(
            animation: _stageColorMotion,
            builder: (BuildContext context, Widget? _) => ColoredBox(
              color: _displayedStageColor ?? appPaletteOf(context).stage,
            ),
          ),
        if (widget.desktopPort == null)
          surface
        else
          ClipRect(
            child: LayoutBuilder(
              builder: (context, size) {
                return Listener(
                  behavior: HitTestBehavior.opaque,
                  onPointerSignal: !draggable
                      ? null
                      : (event) {
                          if (event is PointerScrollEvent &&
                              event.scrollDelta.dy != 0) {
                            unawaited(
                              sendStageZoom(
                                event.scrollDelta.dy < 0 ? 'in' : 'out',
                              ),
                            );
                          }
                        },
                  child: GestureDetector(
                    behavior: HitTestBehavior.opaque,
                    // 鼠标只发一次大位移时，第一段位移也要计入拖动。
                    dragStartBehavior: DragStartBehavior.down,
                    onDoubleTap: draggable
                        ? () => unawaited(sendStageZoom('reset'))
                        : null,
                    onPanUpdate: !draggable
                        ? null
                        : (event) {
                            final moved = _viewOffset + event.delta;
                            setState(
                              () => _viewOffset = Offset(
                                moved.dx.clamp(
                                  -size.maxWidth / 2,
                                  size.maxWidth / 2,
                                ),
                                moved.dy.clamp(
                                  -size.maxHeight / 2,
                                  size.maxHeight / 2,
                                ),
                              ),
                            );
                          },
                    child: Transform.translate(
                      offset: _viewOffset,
                      child: Transform.scale(
                        scale: viewScale,
                        child: RepaintBoundary(child: surface),
                      ),
                    ),
                  ),
                );
              },
            ),
          ),
        // ── 加载态与错误态**不在这里画**（2026-09-11 修的双覆盖层） ──
        //
        // 过去这里另有一套「渲染面加载中 N%」徽标 + 「渲染面错误 + 重试」条，
        // 而 `StageHost` 同样画了一套「模型加载中 N%」幕布 + 「模型加载失败 +
        // 重试」。两套叠在舞台同一块区域上，用户会**同时看到两个重试按钮**、
        // 加载时看到两条不同措辞的进度。
        //
        // 现在唯一实现是 `StageHost`（它同时负责语义标签与指针垫层），
        // 本组件只保留**非状态类**的装饰徽标（FPS）。宿主拿阶段的方式是
        // `onPhaseChanged`，拿错误的方式是 `errorMessage`，重建的方式是
        // `retry()` —— 三条通路都在，一套 UI 就够。
        //
        // 回归：`test/stage_overlay_single_test.dart`。
        //
        // FPS 角标**自己**订阅 `bridge.fpsListenable`（2026-10-01，F-0010-2）：
        // 渲染面每秒一帧 fps，靠整棵舞台 `setState` 刷新等于每秒重建一次
        // 平台视图那一层；订阅之后重建面只剩这个几十像素的药丸
        // （值还没到 → 角标自己占零尺寸，不需要舞台重建）。
        if (widget.showFps && bridge != null && bridge.isReady)
          Positioned(right: 12, top: 12, child: _FpsBadge(bridge: bridge)),
      ],
    );
  }
}

/// 该预设是否走**表情**通道（**显示用**，W7 B②）。
///
/// 唯一真源是标签表的 `channel` 字段（`assets/actions/preset_labels.json`，
/// 与渲染面 `presets.json` 对齐）；**取不到表 / 该 id 没有 channel 时才回落**
/// [kExpressionPresetIds]——那份常量是兜底，不删。
///
/// 与 `settings/sections/director_section.dart` 的 `directorPresetText` 同口径：
/// 两处都优先查表，保证「表情 / 短动作」标签只有一份事实。
bool isExpressionChannel(String id, {PresetLabelTable? labels}) {
  final String? channel = labels?[id]?.channel;
  if (channel != null) return channel == 'expression';
  return isExpressionPreset(id);
}

/// 解析渲染面认的舞台底色串（`#rgb` / `#rrggbb`）。
///
/// 渲染面**只认这两种**，这里也**只认这两种**：认不出来就返回 `null`
/// （= 不指定，让渲染面按 `dark` 自己决定）。宁可不发，也不要发一个格式
/// 可疑的串过去被静默拒掉——那会表现成「主题切了但舞台没变」，
/// 而且**不报错**。
Color? parseStageColorCss(String? css) {
  if (css == null) return null;
  final RegExpMatch? m = RegExp(r'^#([0-9a-fA-F]{6}|[0-9a-fA-F]{3})$')
      .firstMatch(css.trim());
  if (m == null) return null;
  String hex = m.group(1)!;
  if (hex.length == 3) {
    hex = hex.split('').map((String c) => '$c$c').join();
  }
  // 这是从**字符串**还原出来的颜色，不是设计决策——所以拼装用 `fromARGB`
  // 而不是写一个 `Color(0x…)` 字面量（后者会被裸色扫描当成绕过令牌的配色）。
  final int value = int.parse(hex, radix: 16);
  return Color.fromARGB(
    255,
    (value >> 16) & 0xFF,
    (value >> 8) & 0xFF,
    value & 0xFF,
  );
}

/// FPS 角标的**订阅实体**：只监听 `bridge.fpsListenable`。
///
/// 它存在的唯一理由就是「最小重建面」（F-0010-2）：渲染面每秒一帧 `fps`，
/// 而舞台的 build 还背着平台视图那一层——把订阅收在这个小 widget 里，
/// 每秒只有它重建。值还没到（`fps == null`）时占零尺寸，不改变观感。
class _FpsBadge extends StatelessWidget {
  const _FpsBadge({required this.bridge});

  final Live2DBridge bridge;

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<int?>(
    valueListenable: bridge.fpsListenable,
    builder: (BuildContext context, int? fps, Widget? _) =>
        fps == null ? const SizedBox.shrink() : _StageBadge(label: '$fps FPS'),
  );
}

/// 舞台角上的装饰徽标（目前只有 FPS）。
///
/// **只是一个药丸本身**，不带 `Align`：定位由调用方的 `Positioned` 决定。
/// 过去它在内部又套了一层 `Align(topLeft)`，而调用方写的是
/// `Positioned(right: 12, top: 12)` —— `Align` 会撑满 Positioned 给的松弛约束，
/// 于是「右上角」实际渲染在左上角。去掉内层 `Align` 后位置才真的由调用方说了算。
class _StageBadge extends StatelessWidget {
  const _StageBadge({required this.label});

  final String label;

  @override
  Widget build(BuildContext context) {
    return DecoratedBox(
      decoration: BoxDecoration(
        color: appColorsOf(context).glassScrim,
        borderRadius: BorderRadius.circular(AppRadius.pill),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(
          horizontal: Space.s3,
          vertical: Space.s1,
        ),
        child: Text(label, style: Theme.of(context).textTheme.bodySmall),
      ),
    );
  }
}
