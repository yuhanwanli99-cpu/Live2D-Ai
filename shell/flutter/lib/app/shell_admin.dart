/// 管理面接线（**`part of` 组合根**）：模型库 / Mod / 诊断 / 密钥。
///
/// 2026-09-13（rc.3 N1）从 `main.dart` **原样搬出**的行为边界之一——
/// 这里只有「哪个回调接哪个 API」以及落地时的 `_refresh()`，没有新逻辑。
/// 状态字段仍留在 `main.dart` 的 `_ShellRootState` 里：Dart 私有是**库级**的，
/// 且其中几个被 `test/transient_results_test.dart` 的源码扫描钉住。
///
/// 用 `part` + 扩展方法而不是独立协作者的理由见 `main.dart` 头注。
///
part of 'package:live2d_ai_shell/main.dart';

extension _ShellAdminWiring on _ShellRootState {
  // ── 管理面加载（模型 / Mod / 诊断） ───────────────────────────────

  /// 取一次应用状态（拿 `dev_mode`）。
  Future<void> _loadAppStatus() async {
    try {
      final Map<String, Object?> status = await _api.fetchStatus();
      if (!mounted) return;
      final bool dev = status['dev_mode'] == true;
      // 0.3.5 启动恢复：status 的 `active_model_url` 与 `active_model_id`
      // 同源（服务端派生，不是第二套真相）。刷新页面后必须把它写回舞台，
      // 否则 `_activeModelUrl` 一直是 null，iframe 重建就退回白模。
      final String? url = activeModelUrlFromStatus(status);
      bool changed = false;
      final config = status['config_path'] as String?;
      final modelRoot = status['model_root'] as String?;
      if (config != _hostConfigPath || modelRoot != _hostModelRoot) {
        _hostConfigPath = config;
        _hostModelRoot = modelRoot;
        changed = true;
      }
      if (dev != _devMode) {
        _devMode = dev;
        // 2026-10-09：一级「诊断」已取消（内容收进「开发模式」页，且只在
        // devMode 为真时渲染）⇒ **没有任何一级分区会随 dev_mode 消失**，
        // 「关掉开关后把人挪回去」这条分支没有对象了，随之删除。
        // 「开发模式」这一项始终可见（它是打开 dev_mode 的唯一入口）。
        //
        // 仍然只经 [_gotoSection] 换分区（唯一入口）：它清一次性结果，
        // transient_results_test 用源码扫描钉住「只有一处写 _section」。
        changed = true;
      }
      if (url != _activeModelUrl) {
        _activeModelUrl = url;
        changed = true;
      }
      if (changed) _refresh();
    } catch (_) {
      // 忽略：保持旧值（不要把一次网络失败当成「没有 active 模型」）。
    }
  }

  /// 读一次动作预设标签表（best-effort）。
  ///
  /// 表在服务端静态路由 `GET /actions/preset_labels.json`（与渲染面读的
  /// `presets.json` 同一棵树）。取不到 → 空表，调试面板回落显示稳定 id。
  Future<void> _loadPresetLabels() async {
    final PresetLabelTable table = await fetchPresetLabels(widget.host);
    if (!mounted || table.length == 0) return;
    _presetLabels = table;
    // T3（2026-10-13 执行单）：B 栏的 action_cue 行把 preset_id 显示成这张表的
    // zh（旁边保留 id）。注入的是 table.display —— 没有中文名时它自己回 id。
    DirectorObserverFeed.instance.presetLabel = table.display;
    _refresh();
  }

  Future<void> _refreshInstalledMods() async {
    if (_readingModStatus) return;
    _readingModStatus = true;
    try {
      final enabled = await _modsApi.isInstalledAndEnabled('desk-pet');
      if (!mounted || enabled == _deskPetEnabled) return;
      _deskPetEnabled = enabled;
      _refresh();
    } on ApiException {
      // 连接短暂断开时保留最近一次状态。
    } finally {
      _readingModStatus = false;
    }
  }

  Future<void> _loadAdmin() async {
    _adminLoading = true;
    _adminError = null;
    _refresh();
    try {
      final List<ModelInfo> models = await _modelsApi.list();
      final List<ModInfo> mods = await _modsApi.list();
      final Map<String, Object?> status = await _diagApi.status();
      final AppCapabilities caps = await _diagApi.capabilities();
      // 密钥真源状态（键名 + 是否已设置）。**永不包含值**。
      // 失败不连坐：`/env` 挂了不该让整个管理面板报错，所以单独兜底。
      EnvStatus env = _envStatus;
      try {
        env = await _envApi.list();
      } on ApiException {
        env = _envStatus;
      }
      // 0.4.4-rc.2：导演的两条动作偏好（`mods.director.config`）。读不到不连坐，
      // 也**不覆盖**脏草稿（判据在 DirectorMotionDraft.adoptSaved）。
      await _loadDirectorMotionFromServer();
      if (!mounted) return;
      final Object? activeModel = status['active_model_id'];
      _models = models;
      _mods = mods;
      _status = status;
      if (activeModel is String) _modelName = activeModel;
      // 与 id 同源：activate 之后 / 刷新之后舞台都靠它恢复。
      if (status.containsKey('active_model_url')) {
        _activeModelUrl = activeModelUrlFromStatus(status);
      }
      _capabilities = caps;
      _envStatus = env;
      _adminLoading = false;
      _refresh();
      // 日志只有 dev_mode 才可读——**分开取**，403 不该让整个面板失败。
      await _loadLogs();
    } on ApiException catch (e) {
      if (!mounted) return;
      _adminError = e.toString();
      _adminLoading = false;
      _refresh();
    }
  }

  /// 读一次导演的**动作偏好**（`GET /api/v1/mods/director/config`）。
  ///
  /// 0.4.4-rc.2：导演两条下拉（`motion_bias` / `motion_rate`）的值真源是
  /// `mods.json` 的 `mods.director.config`。404（导演不在注册表）/ 网络失败都
  /// **不报错、不连坐**：保持当前已知值（首次加载 = 缺省 normal）。脏草稿不会被
  /// 覆盖（`DirectorMotionDraft.adoptSaved` 的判据），所以「重新载入」可放心调。
  Future<void> _loadDirectorMotionFromServer() async {
    try {
      final Map<String, Object?> config = await _modsApi.config('director');
      if (!mounted) return;
      _directorMotion.adoptSaved(config);
    } on ApiException {
      // 读不到（404 / 网络）：保持现状，不回退成一个「猜的」配置。
    }
  }

  /// 保存一个密钥到 `.env`（`PUT /api/v1/env`）。
  ///
  /// 契约（rc.2）：`.env` 是唯一密钥真源；后端写完刷新快照 + 重建 LLM/TTS client。
  /// **但「写盘成功」与「引擎装上」是两件事**（S-002，2026-10-16）：能不能立即生效
  /// 由服务端回的 `apply_status` 说了算，所以这里把 [EnvWriteResult] 原样交回给
  /// `EnvKeyField`——它按状态分两句说，不再写死「立即生效」。
  ///
  /// 值**只在参数里出现**：不写进 state、不进日志、不回显。保存后重读一次
  /// `GET /api/v1/env` 只为刷新「已设置/未设置」这个布尔。
  Future<EnvWriteResult> _saveEnvKey(String key, String value) async {
    final EnvWriteResult result = await _envApi.write(key, value);
    if (!mounted) return result;
    try {
      final EnvStatus env = await _envApi.list();
      if (!mounted) return result;
      _envStatus = env;
      _refresh();
    } on ApiException {
      // 写成功了但读状态失败：不动现有状态（`EnvKeyField` 自己的提示仍然准确）。
    }
    return result;
  }

  Future<void> _loadLogs() async {
    try {
      final status = await _diagApi.status();
      if (!mounted) return;
      if (status['dev_mode'] != true) {
        _logs = const <LogLine>[];
        _logsError = null;
        _refresh();
        return;
      }
      final List<LogLine> lines = await _diagApi.logs();
      if (!mounted) return;
      _logs = lines;
      _logsError = null;
      _refresh();
    } on ApiException catch (e) {
      if (!mounted) return;
      _logs = const <LogLine>[];
      // 403 dev_mode_required 是**预期**结果，原文照显（不伪装成空日志）。
      _logsError = e.code == 'dev_mode_required'
          // 文案要指**界面上的开关**：过去说「需服务端以 dev_mode 启动」，
          // 而那时界面上根本打不开它（开关被自己所在的分区藏起来了）。
          ? '日志需要先打开「开发模式」（设置 → 开发模式）'
          : e.toString();
      _refresh();
    }
  }

  /// 激活模型：**改 registry + 让舞台真的换皮**，两件都做完才算成功。
  ///
  /// 契约（rc.2 冻结）：后端 `POST /models/{id}/activate` 只登记 + 回一个可 GET 的
  /// `model_url`，**不推送、不通知渲染面**；换模由这里 `sendSync(model:)` 发起，
  /// 并以渲染面 `loaded` 回执为准。**收条之前一律不说「已切换」**——
  /// 那正是「激活了但没换皮」最伤人的地方：用户看界面说成功了，舞台还是旧皮。
  Future<void> _activateModel(String id) async {
    _busyId = id;
    _adminMessage = '正在切换模型…';
    _modelSwapFailed = false;
    _refresh();
    try {
      final ActivateResult r = await _modelsApi.activate(id);
      if (!mounted) return;
      if (r.modelUrl.isEmpty) {
        // 没给可加载地址 = 换不了皮，如实说，别报成功。
        _busyId = null;
        _modelSwapFailed = true;
        _adminMessage = '已登记 ${r.activeId}，但服务端没有返回可加载的 model_url，舞台未切换';
        _refresh();
        await _loadAdmin();
        return;
      }
      // 先记住：retry / 重建 iframe 后仍加载这个模型。
      _activeModelUrl = r.modelUrl;
      _refresh();
      final bool swapped =
          await _stageKey.currentState?.swapModel(r.modelUrl) ?? false;
      if (!mounted) return;
      _busyId = null;
      _modelSwapFailed = !swapped;
      if (swapped) {
        _adminMessage = '已切换到 ${r.activeId}（舞台已确认生效）';
      } else if (r.requiresRestart) {
        _adminMessage = '已切换到 ${r.activeId}，但渲染面未确认；服务端称需重启生效';
      } else {
        // 用户主动切换失败**不得静默回白模**：registry 已是新模型，舞台保留
        // 旧皮套；这里只说事实，并给出「重试换皮」。
        _adminMessage = '已登记 ${r.activeId}，但渲染面未确认：舞台仍显示上一个模型（可重试换皮）';
      }
      _refresh();
      await _loadAdmin();
    } on ApiException catch (e) {
      if (!mounted) return;
      _busyId = null;
      _modelSwapFailed = true;
      _adminMessage = '激活失败：${e.message}';
      _refresh();
    }
  }

  /// 重试换皮：只重发 `sync(model)`，**不重新 activate**（registry 已登记）。
  ///
  /// 失败仍是失败：不回落 bai、不把舞台错误态当成功。
  Future<void> _retryModelSwap() async {
    final String? url = _activeModelUrl;
    if (url == null || url.isEmpty) return;
    _busyId = _modelName.isEmpty ? null : _modelName;
    _adminMessage = '正在重试换皮…';
    _refresh();
    final bool swapped = await _stageKey.currentState?.swapModel(url) ?? false;
    if (!mounted) return;
    _busyId = null;
    _modelSwapFailed = !swapped;
    _adminMessage = swapped
        ? '已切换到 ${_modelName.isEmpty ? url : _modelName}（舞台已确认生效）'
        : '舞台仍未确认 ${_modelName.isEmpty ? url : _modelName}（旧模型保留）';
    _refresh();
  }

  Future<void> _importModel() async {
    _busyId = '导入模型';
    _refresh();
    try {
      final file = await openFile(
        acceptedTypeGroups: [
          const XTypeGroup(label: 'Live2D 模型', extensions: ['json']),
        ],
      );
      if (file == null || !mounted) return;
      if (!file.name.toLowerCase().endsWith('.model3.json')) {
        _adminMessage = '请选择以 .model3.json 结尾的模型文件';
        return;
      }
      final id = await _modelsApi.importLocal(file.path);
      if (!mounted) return;
      _adminMessage = '已导入 $id，点「激活」即可换皮';
      await _loadAdmin();
    } catch (error) {
      if (mounted) _adminMessage = '导入失败：$error';
    } finally {
      if (mounted) {
        _busyId = null;
        _refresh();
      }
    }
  }

  void _dropNotice(String message) {
    ScaffoldMessenger.of(context)
        .showSnackBar(SnackBar(content: Text(message)));
  }

  Future<void> _dropModel(String path, bool directory) async {
    if (_busyId != null) {
      _dropNotice('模型库正在处理另一项操作，请稍后再拖入。');
      return;
    }
    _busyId = '导入模型';
    _refresh();
    try {
      final files = await desktopModelFiles(path, directory);
      if (!mounted) return;
      if (files.isEmpty) {
        _dropNotice('文件夹里没有 .model3.json，原模型已保留。');
        return;
      }
      final selected = files.length == 1
          ? files.single
          : await showDialog<String>(
              context: context,
              builder: (context) => SimpleDialog(
                title: const Text('选择要导入的模型'),
                children: [
                  for (final file in files)
                    SimpleDialogOption(
                      onPressed: () => Navigator.of(context).pop(file),
                      child: Text(file.substring(path.length + 1)),
                    ),
                ],
              ),
            );
      if (!mounted || selected == null) return;
      final id = await _modelsApi.importLocal(selected);
      if (!mounted) return;
      final previous = _status['active_model_id'] as String?;
      await _activateModel(id);
      if (!mounted) return;
      if (!_modelSwapFailed) {
        _dropNotice('已导入并切换模型。');
        return;
      }
      if (previous != null && previous.isNotEmpty) {
        await _activateModel(previous);
      } else {
        await _modelsApi.deactivate();
        if (!mounted) return;
        _activeModelUrl = null;
      }
      if (mounted) {
        _dropNotice(_modelSwapFailed ? '模型未能切换，请在模型库重试。' : '新模型未能加载，已恢复原模型。');
      }
    } on ApiException catch (error) {
      if (mounted) _dropNotice('模型导入失败，${error.message}');
    } on FileSystemException {
      if (mounted) _dropNotice('读不到模型文件夹，原模型已保留。');
    } finally {
      if (mounted) {
        _busyId = null;
        _refresh();
      }
    }
  }

  Future<void> _installFunctionPackages() async {
    final baseDir = FunctionPackageInstaller.exeDir();
    if (baseDir == null) return;
    await showFunctionPackagesDialog(
      context,
      FunctionPackageInstaller(port: widget.host.port, baseDir: baseDir),
    );
    if (mounted) await _loadAdmin();
  }

  Future<void> _toggleMod(String id, bool enabled) async {
    _busyId = id;
    _refresh();
    try {
      final ModToggleResult accepted = await _modsApi.setEnabled(id, enabled);
      if (!mounted) return;
      if (accepted.pending) {
        // 2026-10-09：服务端**受理**了但还没生效（生命周期动作在后台线程跑，
        // 不堵接受循环）。这里如实显示「正在启动…」，并轮询到有结论为止——
        // **绝不把「还在启动」写成成功**。
        _adminMessage = '正在${enabled ? '启用' : '停用'} $id…';
        _refresh();
        final ModInfo? settled = await _modsApi.awaitSettled(id);
        if (!mounted) return;
        _busyId = null;
        if (settled == null) {
          _adminMessage = '$id 还没给出结果（可稍后回「扩展」看它的状态）';
        } else if (settled.status == 'failed') {
          _adminMessage =
              '$id ${enabled ? '启用' : '停用'}失败：${settled.lastError ?? '服务端没给原因'}';
        } else {
          _adminMessage = '${enabled ? '已启用' : '已停用'} $id';
        }
        _refresh();
        _notifyModChanged(_adminMessage!);
        await _loadAdmin();
        return;
      }
      _busyId = null;
      _adminMessage = '${enabled ? '已启用' : '已停用'} $id';
      _refresh();
      // L1 基座：Mod 启停是**运行行为变更**，必须给统一的重新点火/重启提示。
      _notifyModChanged(_adminMessage!);
      await _loadAdmin();
    } on ApiException catch (e) {
      if (!mounted) return;
      _busyId = null;
      _adminMessage = '操作失败：${e.message}';
      _refresh();
    }
  }

  /// 保存一个 Mod 的配置（`POST /api/v1/mods/{id}/config`）。
  ///
  /// 服务端对 mutating 请求校验 `Content-Type: application/json` 与 loopback
  /// Origin（浏览器自动带 Origin）——两样由 `ModsApi.setConfig` 保证。
  /// 失败**不在这里吞**：抛回给卡片，由它把带码的文案显示在字段下面。
  Future<ModConfigResult> _saveModConfig(
    String id,
    Map<String, Object?> config,
  ) async {
    final ModConfigResult result = await _modsApi.setConfig(id, config);
    if (!mounted) return result;
    _adminMessage = result.ok ? '$id 配置已保存' : '$id 配置保存失败';
    _refresh();
    // 2026-10-09（两类 TTS）：**成功的配置保存不再走 `_notifyModChanged`**。
    // 服务端在已启用时已经 restart 过这个 Mod（按钮就叫「保存并应用」），界面
    // 再挂一条「需重新点火 / 重启后生效」的常驻条就是**谎报**——用户刚按的
    // 那一下就是让它生效。启停开关（`_toggleMod`）仍然通知：那是真的需要重新
    // 点火才生效的运行行为变更。
    //
    // 配置可能顺带改了别的段（例如 `[action]` 幅度），而设置草稿是另一份真源：
    // **草稿不脏**时才重取一次。`load()` 会丢掉草稿，脏的时候跳过（用户正在
    // 输入的东西不能因为保存了一次 Mod 配置就被抹掉）。
    if (!_settings.dirty) {
      await _settings.load();
      if (!mounted) return result;
      _refresh();
    }
    // 重新取一次列表：让界面回填服务端归一化后的 config（卡片据此刷新草稿）。
    await _loadAdmin();
    return result;
  }

  Future<void> _copyDiagnostics(DiagnosticsSnapshot snapshot) async {
    await copySnapshot(snapshot);
    if (!mounted) return;
    _copied = true;
    _refresh();
    await Future<void>.delayed(const Duration(seconds: 2));
    if (mounted) {
      _copied = false;
      _refresh();
    }
  }
}
