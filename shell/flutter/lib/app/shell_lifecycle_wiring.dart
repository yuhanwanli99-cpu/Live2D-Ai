part of 'package:live2d_ai_shell/main.dart';

extension _ShellLifecycleWiring on _ShellRootState {
  void _initShell() {
    // 会话 baseline 的第 ① 路交付（D28）：host 随 chat/stop 响应体回。
    // 值不进任何字段——回调里解析成一次性下发清单，立即应用后即丢。
    _hostClient = LocalHostClient(widget.host);
    final base = widget.host.origin;
    _api = ApiClient(base: base, client: _hostClient,
        onSessionBaseline: _onSessionBaselineDelivered);
    _modelsApi = ModelsApi(base: base, client: _hostClient);
    _envApi = EnvApi(base: base, client: _hostClient);
    _modsApi = ModsApi(base: base, client: _hostClient);
    _diagApi = DiagnosticsApi(base: base, client: _hostClient);
    // 语音**听写**（2026-11-16）：录一段 16 位单声道 WAV → `POST /api/v1/voice/asr`
    // → 文本进输入框。**不自动发送**、不唤醒词、不打已退休的 /voice/transcript。
    // 录音平台能力由 `createWavRecorder()` 条件导入（VM/不支持 → null，按钮禁用并说明）。
    _voiceApi = VoiceApi(base: base, client: _hostClient);
    _voiceListen = VoiceListenController(
      recorder: createWavRecorder(),
      transcribe: (List<int> wav) async {
        final VoiceAsrResult result = await _voiceApi.transcribe(wav);
        return result.text;
      },
      // 定稿（成功与失败都走它）：空串 = 没听清 → 宿主什么都不做。
      onDictation: _onVoiceResult,
    );
    _settings = SettingsController(api: _api);
    // 动作幅度的**即时预览**（2026-09-16 修）：三滑条改的是设置草稿，
    // 草稿一变就防抖下发渲染面——不必先点「保存」。
    // 监听放在这里（而不是 ListenableBuilder 的 builder 里）的理由：
    // builder 只在「有东西重建」时跑，而拖动滑条恰好**只改草稿**；
    // 监听器与「保存 / 放弃 / 重新加载」共用同一条路（那三条都会 notify）。
    _settings.addListener(_onActionScalesModelContextChanged);
    _ws = WsClient(url: widget.host.replace(scheme: 'ws', path: '/ws/state').toString(),
        origin: base);
    _audio = AudioPlayer(widget.host, _hostClient)..start();
    // 静音与音量是纯本机输出设置（不经渲染面）：**默认出声**。
    _audio.muted = widget.prefs.muted;
    _audio.volume = widget.prefs.volume;
    // 停止 / 新消息的取消纪律（V7 §6.6 / V10 §9.3）：四个出口都在本 State 上。
    // 顺序由 [StageCancellation] 钉住（纯逻辑、VM 可测），这里只提供实体。
    _stageCancellation = StageCancellation(
      // 按句动作队列由宿主在停止或接受新消息时清空。
      clearCuePlan: (String reason) {},
      revokeStage: (String reason) {
        final Live2DStageState? stage = _stageKey.currentState;
        if (stage != null) {
          _recordPresetRequest(id: 'none', source: reason);
        }
        unawaited(stage?.applyPreset('none', source: reason));
      },
      dropPendingAudio: (String reason) => _audio.interrupt(),
      returnToBaseline: _requestSessionBaseline,
    );
    // 背景轮播：首次对表（`_applyPrefs` 也会在桥就绪后再对一次）。
    syncSlideshow(widget.prefs, restoreSelection: true);
    // 会话存档：启动时读一次，之后每次变动写回。
    //
    // **落盘时机由 `ChatController` 决定**（一轮结束 / 会话操作），
    // 不是每条消息——`text_delta` 是毫秒级的，逐条写会把主线程拖垮。
    _savedArchive = jsonEncode(widget.sessions.toJson());
    _chat = ChatController(
      api: _api,
      ws: _ws,
      audio: _audio,
      sessions: widget.sessions,
      persistSessions: _saveSessions,
    );
    // 2026-11-16（热槽记忆 M3 前端半边）：草稿探针要读 `_api` 与 `_chat`，
    // 所以必须排在**这两个 late final 赋值之后**——提前一行就是
    // `LateInitializationError`（启动即崩，debug 红屏）。
    _initDraftProbe();

    _stageClockSubscription = _audio.stageClock.listen((sample) {
      DirectorObserverFeed.instance.pushStageClock(
        seg: sample.seg, posMs: sample.posMs, playing: sample.playing,
      );
    });

    // 相位跟踪器自己订阅 WS（只读消费，与 ChatController 互不干扰）。
    _statusSubscription = _ws.statuses.listen(_ui.onWsStatus);
    _eventSubscription = _ws.events.listen((WsEvent event) {
      // 阶段5 W5a：B 栏事件流（text_delta / text_fallback 同时进 D 栏左列）。
      DirectorObserverFeed.instance.pushWsEvent(event);
      final bool wasMuted = _serverMuted;
      _ui.consume(event);
      if (event is AudioEvent && event.muted != wasMuted) {
        _rebuild(() => _serverMuted = event.muted);
      }
      // P0-4：角色播报期间**暂停听**（自己的声音 / 环境人声会误触发），
      // 播报结束自动恢复常驻；PTT 进行中不抢。
      if (event is RuntimeStatusEvent) {
        if (event.event == 'voice_started') {
          unawaited(_voiceListen.suspendForPlayback());
        } else if (event.event == 'voice_ended') {
          unawaited(_voiceListen.resumeAfterPlayback());
        }
      }
      if (event is ActionCueEvent && event.baseline) {
        _applyBaselineCues(event.cues, event.reason ?? 'baseline');
      }
    });

    _ws.connect();
    unawaited(_loadAppStatus());
    unawaited(_refreshInstalledMods());
    _modStatusTimer = Timer.periodic(const Duration(seconds: 1), (_) {
      unawaited(_refreshInstalledMods());
    });
    // 启动就取一次 voice-input 的启停：主界面「听」按钮旁要能**先**给红字
    // （而不是等用户说完才由 403 回来说）。
  }

  /// 渲染面每采纳一次 loaded（含首次装载，0.3.6 T2）：模型身份进 dev 可观测面。
  ///
  /// **只记内存**：不新增 WS 帧、不落盘（导演可观测栏的红线）。B 栏因此能
  /// 看到 model_id / model_epoch / field_map 来源与降级原因——换模到底换了
  /// 哪个模型、哪个 epoch，开发者面有唯一证据。
  void _onStageModelLoaded(ModelLoadedInfo info) {
    final FieldMapInfo? map = info.fieldMap;
    DirectorObserverFeed.instance.pushModelLoaded(
      url: info.url,
      modelId: info.modelId,
      modelEpoch: info.modelEpoch,
      fieldMapSource: map?.source,
      fieldMapDegraded: map?.degraded ?? false,
      fieldMapReason: map?.reason,
    );
  }

  /// 换模成功后按渲染面确认的模型重绑动作幅度。
  void _onStageModelSwapped(ModelLoadedInfo info) {
    if (!mounted) return;
    final ActionSettingsView? action = _settings.remote?.action;
    _actionScalesSyncer.setModelContext(
      activeModelId: (info.modelId ?? '').isEmpty ? null : info.modelId,
      overrides: action == null
          ? const <String, Map<String, double>>{}
          : toModelOverrideMap(action.models),
    );
    _syncActionScalesNow(force: true);
    // ③ C 栏记下这次「两槽放回」的请求（真帧由舞台紧接着下发，source=swap）。
    _recordPresetRequest(id: 'none', source: 'swap');
  }

  void _didUpdateShell(ShellRoot oldWidget) {
    if (oldWidget.prefs == widget.prefs) return;
    // 已保存那份变了（保存成功 / 水合回填背景库）：它才是舞台与音频的真源，
    // 重新下发一次；轮播也重新对表（库长度 / 随机 / 间隔可能都变了）。
    //
    // 刻意**不**在这里清 `_prefsDraft`：保存成功由 `_saveAll` 自己清；水合回填
    // 只动背景域，用户在水合窗口里攒下的偏好草稿必须保留（与 F-0013-1 同一条
    // 教训：窗口期的改动不能被整份旧值回滚）。
    _applyPrefs();
    syncSlideshow(
      widget.prefs,
      restoreSelection:
          oldWidget.prefs.startupBackgroundId != widget.prefs.startupBackgroundId,
    );
  }

  void _disposeShell() {
    _disposeDraftProbe();
    _modStatusTimer?.cancel();
    unawaited(_statusSubscription?.cancel());
    unawaited(_eventSubscription?.cancel());
    unawaited(_stageClockSubscription?.cancel());
    // 先摘播放忙闲的监听（`_audio.dispose` 会销毁那个 ValueNotifier）。
    _actionScalesSyncer.dispose();
    _settings.removeListener(_onActionScalesModelContextChanged);
    _ui.dispose();
    _slideshow.dispose();
    _live.dispose();
    _settings.dispose();
    _prefsRevision.dispose();
    // T2（2026-10-13）：Mod 表单草稿登记处（卡片在 dispose 里注销，这里兜底）。
    _modDrafts.dispose();
    _modelsApi.dispose();
    _envApi.dispose();
    _modsApi.dispose();
    _diagApi.dispose();
    _voiceListen.dispose();
    _voiceApi.dispose();
    _chat.dispose();
    _ws.dispose();
    _audio.dispose();
    _api.dispose();
    _input.dispose();
  }
}

extension _ShellDeskPetSwitch on _ShellRootState {
  Future<void> _switchToDeskPet() async {
    bool focused = false;
    try {
      final pid = await _modsApi.runningWindowProcess('desk-pet');
      if (pid != null) {
        focused = await const MethodChannel('live2d_ai/window')
                .invokeMethod<bool>('activateProcessWindow', pid) ??
            false;
      }
    } catch (_) {
      // 下面统一显示能采取的下一步。
    }
    if (!focused && mounted) {
      ScaffoldMessenger.of(context).showSnackBar(const SnackBar(
        content: Text('桌宠窗口还没打开，请在扩展设置检查桌宠运行状态。'),
      ));
    }
  }
}
