/// Mod 管理 API（`GET /api/v1/mods` + `POST /api/v1/mods/{id}/{action}`）。
///
/// 契约来源：`crates/live2d-ai-desktop/src/web_api/mods_routes.rs`（读源码确认）。
///
/// # 「启用」这件事在 Mod 边界上是敏感的
///
/// Mod 是本项目**唯一**允许往里堆功能的地方（用户裁决：「堆砌就往 mod 方向
/// 仅提供接口即可」）。所以这个面板的职责是**如实呈现**每个 Mod 的状态与
/// 配置入口，而**不是**替 Mod 创造核心能力。
///
/// # 2026-09-13（rc.4 M2）：`settings_spec` 发现闭环
///
/// `GET /api/v1/mods` 现在可以带出每个 Mod 自描述的 `settings_spec`：
/// 前端**不再为每个 Mod 硬编码表单**，而是按 spec 渲染 Bool / String /
/// Number / Select 四种基础控件（`crates/live2d-ai-mod-system` 的注册契约）。
/// 旧 Mod 没有 spec → `settingsSpec == null`，面板保持「只有开关」的现状。
///
/// 两条容错纪律：
/// - **未知 kind 跳过、不崩**：服务端将来新增类型时，旧前端只是少一个字段；
/// - `secret=true` 的 String 服务端**不回值**，界面渲染为密码框，空 = 不修改。
library;

import 'dart:convert';

import 'package:http/http.dart' as http;

import 'api_client.dart';

/// `settings_spec.fields[].options[]` 的一项（select 用）。
class ModSelectOption {
  const ModSelectOption({required this.value, required this.label});

  final String value;
  final String label;
}

/// 设置字段的基础类型。**协议里将来可能有更多**——解析时未知取值直接跳过。
enum ModFieldKind { bool, string, number, select }

/// `settings_spec.fields[]` 的一项（四种基础类型的最小子集）。
///
/// 用一个扁平类而不是四个子类：字段的公共部分（key/label/default）远多于
/// 差异部分，扁平结构让「未知 kind 跳过」与「按 kind 分派」都只需一处判断。
class ModSettingField {
  const ModSettingField({
    required this.kind,
    required this.key,
    required this.label,
    this.secret = false,
    this.defaultValue,
    this.min,
    this.max,
    this.options = const <ModSelectOption>[],
  });

  final ModFieldKind kind;
  final String key;
  final String label;

  /// 仅 String 有意义：true = 密钥，服务端不回值、界面用密码框。
  final bool secret;

  /// spec 声明的默认值（config 缺该键时用它回填）。
  final Object? defaultValue;

  /// 仅 number 有意义。
  final num? min;
  final num? max;

  /// 仅 select 有意义。
  final List<ModSelectOption> options;

  /// 解析一项；**不认识的 kind / 无法渲染的项返回 null**，由调用方跳过。
  static ModSettingField? fromJson(Map<String, Object?> json) {
    final String key = _str(json['key']);
    if (key.isEmpty) return null;
    final ModFieldKind? kind = switch (_str(json['kind'])) {
      'bool' => ModFieldKind.bool,
      'string' => ModFieldKind.string,
      'number' => ModFieldKind.number,
      'select' => ModFieldKind.select,
      // 未知 kind：跳过，不崩。旧前端 + 新服务端是正常组合。
      _ => null,
    };
    if (kind == null) return null;

    final List<ModSelectOption> options = <ModSelectOption>[];
    final Object? rawOptions = json['options'];
    if (rawOptions is List) {
      for (final Object? raw in rawOptions) {
        if (raw is! Map) continue;
        final Map<String, Object?> o = _stringKeys(raw);
        final String value = _str(o['value']);
        if (value.isEmpty) continue;
        final String label = _str(o['label']);
        options.add(
          ModSelectOption(value: value, label: label.isEmpty ? value : label),
        );
      }
    }
    // 没有可选项的 select 渲染不出来（Dropdown 会断言失败）——跳过。
    if (kind == ModFieldKind.select && options.isEmpty) return null;

    final String label = _str(json['label']);
    return ModSettingField(
      kind: kind,
      key: key,
      label: label.isEmpty ? key : label,
      secret: json['secret'] == true,
      defaultValue: json['default'],
      min: json['min'] is num ? json['min']! as num : null,
      max: json['max'] is num ? json['max']! as num : null,
      options: options,
    );
  }
}

/// `settings_spec`：Mod 自描述的表单。
class ModSettingsSpec {
  const ModSettingsSpec({
    required this.modId,
    required this.title,
    required this.version,
    required this.fields,
  });

  final String modId;
  final String title;
  final int version;
  final List<ModSettingField> fields;

  /// 解析 `spec` 对象；**不是对象返回 null**（旧 Mod 没有 spec）。
  static ModSettingsSpec? fromJson(Map<String, Object?>? json) {
    if (json == null) return null;
    final List<ModSettingField> fields = <ModSettingField>[];
    final Object? rawFields = json['fields'];
    if (rawFields is List) {
      for (final Object? raw in rawFields) {
        if (raw is! Map) continue;
        final ModSettingField? f = ModSettingField.fromJson(_stringKeys(raw));
        if (f != null) fields.add(f);
      }
    }
    return ModSettingsSpec(
      modId: _str(json['mod_id']),
      title: _str(json['title']),
      version: _int(json['version']),
      fields: fields,
    );
  }
}

/// `POST /api/v1/mods/{id}/{enable,disable}` 的受理结果（2026-10-09）。
class ModToggleResult {
  const ModToggleResult({required this.ok, this.pending = false});

  /// 服务端是否受理了这次动作（`ok != false`）。
  final bool ok;

  /// **受理了但还没生效**（服务端回 202）：真正的结论要轮询
  /// [ModsApi.awaitSettled]。界面上这时必须显示「正在启动…」。
  final bool pending;
}

/// `POST /api/v1/mods/{id}/config` 的结果。
///
/// 服务端回 `{"ok":true,"restarted":true}` 或 `{"ok":true,"enabled":false}`。
class ModConfigResult {
  const ModConfigResult({
    required this.ok,
    this.restarted = false,
    this.enabled,
  });

  final bool ok;

  /// 配置生效需要服务端重启该 Mod。
  final bool restarted;

  /// 保存后该 Mod 是否仍启用；`null` = 服务端没回这个键。
  final bool? enabled;
}

/// `GET /api/v1/mods/{id}/state` 的结果（Wave 3：运行态可读）。
///
/// host 契约（`web_api/mods_routes.rs::handle_mod_state_get`）：
/// `200 {"id":"…","enabled":true,"state":{…}}`。`state` 的形状由**各 Mod 自报**
///（`ModRuntime::state_json`），前端只按 key 渲染、不解释语义。
class ModStateResult {
  const ModStateResult({
    required this.id,
    required this.enabled,
    required this.state,
  });

  final String id;

  /// 服务端回显的启用态（`state` 本身只含运行值）。
  final bool enabled;

  /// Mod 自报的运行态快照。空 map = 该 Mod 没上报任何字段。
  final Map<String, Object?> state;

  factory ModStateResult.fromJson(Map<String, Object?> json) => ModStateResult(
    id: _str(json['id']),
    enabled: json['enabled'] == true,
    state: _obj(json['state']) ?? const <String, Object?>{},
  );
}

/// `POST /api/v1/mods/{id}/command` 的结果（产品级加强波次）。
///
/// host 契约（`web_api/mods_routes.rs` 的 `action == "command"` 分支）：
/// `200 {"ok":true,"result":{…}}`。`result` 的形状由各 Mod 自定
///（与 `state` 同一立场：前端只按 key 展示、不解释语义）。
class ModCommandResult {
  const ModCommandResult({
    required this.ok,
    this.result = const <String, Object?>{},
  });

  final bool ok;

  /// Mod 自报的命令结果（已脱敏）；缺省 `{}`。
  final Map<String, Object?> result;
}

/// `GET /api/v1/mods` 的列表项。
class ModInfo {
  const ModInfo({
    required this.id,
    required this.name,
    required this.version,
    required this.apiVersion,
    required this.enabled,
    required this.status,
    this.config = const <String, Object?>{},
    this.settingsSpec,
    this.lastError,
  });

  final String id;
  final String name;
  final String version;
  final int apiVersion;

  /// 是否已启用。
  final bool enabled;

  /// 服务端上报的运行状态（`running` / `disabled` / 其它）。
  final String status;

  /// 服务端当前落盘的配置（表单回填用；密钥字段不在里面）。
  final Map<String, Object?> config;

  /// 自描述表单；**旧 Mod 为 null**（面板只显示开关）。
  final ModSettingsSpec? settingsSpec;

  /// 最近一次失败的**原始文案**（可能含脚本 stderr 的尾巴）；正常时为 null。
  ///
  /// 服务端在 `GET /api/v1/mods` 的每一项里带 `last_error`（2026-10-09）——
  /// 只给 `status: "failed"` 的话，用户看不到脚本到底说了什么。
  final String? lastError;

  /// 是否正在运行。
  bool get isRunning => status == 'running';

  /// 状态的中文标签（**每个状态都要有文字**，不靠颜色）。
  /// 注意 @@failed@@：服务端序列化的是 @@ModStatus::as_str()@@，失败态写的是
  /// @@failed@@（不是 @@error@@）。两个都认——只认一个的话，坏 Mod 会在卡片上
  /// 露出裸英文 @@failed@@，「出错」提示永远不出现（persona 轨实测抓到）。
  String get statusLabel => switch (status) {
    'running' => '运行中',
    'disabled' => '已停用',
    'error' => '出错',
    'failed' => '出错',
    'starting' => '启动中',
    _ => status.isEmpty ? '未知' : status,
  };

  factory ModInfo.fromJson(Map<String, Object?> json) => ModInfo(
    id: _str(json['id']),
    name: _str(json['name']),
    version: _str(json['version']),
    apiVersion: _int(json['api_version']),
    enabled: json['enabled'] == true,
    status: _str(json['status']),
    config: _obj(json['config']) ?? const <String, Object?>{},
    settingsSpec: ModSettingsSpec.fromJson(_obj(json['settings_spec'])),
    lastError: json['last_error'] is String && (json['last_error']! as String).isNotEmpty
        ? json['last_error']! as String
        : null,
  );
}

class ModsApi {
  ModsApi({String? base, http.Client? client})
    : _base = _normalize(base ?? const String.fromEnvironment('API_BASE')),
      _client = client ?? http.Client();

  final String _base;
  final http.Client _client;

  Uri _uri(String path) => Uri.parse('$_base$path');

  /// `GET /api/v1/mods`。
  Future<bool> isInstalledAndEnabled(String id) async {
    final response = await _guard(() => _client.get(_uri('/api/v1/mods/discovered')).timeout(const Duration(seconds: 3)));
    if (response.statusCode != 200) throw _error(response);
    final rows = _decode(response.body)['discovered'];
    if (rows is! List) return false;
    return rows.whereType<Map>().any((mod) => mod['id'] == id && mod['enabled'] == true);
  }

  Future<int?> runningWindowProcess(String id) async {
    final response = await _guard(() => _client.get(_uri('/api/v1/mods/runtime')));
    if (response.statusCode != 200) throw _error(response);
    final mods = _decode(response.body)['mods'];
    if (mods is! List) return null;
    for (final mod in mods.whereType<Map>()) {
      if (mod['id'] == id && mod['function_ready'] == true && mod['closed'] != true) {
        return mod['pid'] as int?;
      }
    }
    return null;
  }

  Future<List<ModInfo>> list() async {
    final http.Response response = await _guard(
      () => _client.get(_uri('/api/v1/mods')),
    );
    if (response.statusCode != 200) throw _error(response);
    final Object? raw = _decode(response.body)['mods'];
    if (raw is! List) return const <ModInfo>[];
    return raw
        .whereType<Map<Object?, Object?>>()
        .map((Map<Object?, Object?> m) => ModInfo.fromJson(_stringKeys(m)))
        .where((ModInfo m) => m.id.isNotEmpty)
        .toList();
  }

  /// `POST /api/v1/mods/{id}/{action}`；`action` ∈ `enable` / `disable`。
  ///
  /// **2026-10-09**：服务端把生命周期动作挪到后台线程（不堵 tiny_http 的接受
  /// 循环），所以回的是 `202 + {"ok":true,"pending":true}`——受理 ≠ 生效。
  /// 200（旧服务端 / 已经生效）与 202 都算受理成功，差别在 [ModToggleResult.pending]。
  Future<ModToggleResult> setEnabled(String id, bool enabled) async {
    final http.Response response = await _guard(
      () => _client.post(
        _uri(
          '/api/v1/mods/${Uri.encodeComponent(id)}/${enabled ? 'enable' : 'disable'}',
        ),
      ),
    );
    if (response.statusCode != 200 && response.statusCode != 202) {
      throw _error(response);
    }
    final Map<String, Object?> body = _decode(response.body);
    return ModToggleResult(
      ok: body['ok'] != false,
      pending: response.statusCode == 202 || body['pending'] == true,
    );
  }

  /// 轮询到某个 Mod **不再处于「启动中」**为止（2026-10-09）。
  ///
  /// 异步受理之后，enable / disable / restart 的结论只在后台线程跑完时才落到
  /// `running` / `failed` / `disabled`。这里等到有结论或超时；**超时返回
  /// null**——调用方必须如实说「还没有结果」，不许把「还在启动」写成成功。
  ///
  /// 住 `lib/api/` 是因为这两条时长是**协议时序**（受理轮询），不是 UI 过渡
  /// 时长（见 test/design_tokens_lint_test.dart 的豁免口径）。
  Future<ModInfo?> awaitSettled(String id, {int attempts = 80}) async {
    for (int i = 0; i < attempts; i++) {
      await Future<void>.delayed(const Duration(milliseconds: 250));
      final List<ModInfo> mods = await list();
      ModInfo? found;
      for (final ModInfo m in mods) {
        if (m.id == id) {
          found = m;
          break;
        }
      }
      if (found != null && found.status != 'starting') return found;
    }
    return null;
  }

  /// `GET /api/v1/mods/{id}/config`：读取单个 Mod **已保存**的配置。
  ///
  /// 响应 `200 {"id":"…","config":{…}}`；`secret=true` 的字段由服务端脱敏
  /// （永不出现在响应里）。404（这个 id 不在注册表）/ 其它非 200 抛
  /// [ApiException]——调用方（导演卡读 `motion_bias` / `motion_rate`）吞掉它
  /// 并回缺省值，**不替服务端猜配置**。只读 GET：不校验 Origin、不需要
  /// `Content-Type`（与 [state] 同口径）。
  Future<Map<String, Object?>> config(String id) async {
    final http.Response response = await _guard(
      () => _client.get(_uri('/api/v1/mods/${Uri.encodeComponent(id)}/config')),
    );
    if (response.statusCode != 200) throw _error(response);
    return _obj(_decode(response.body)['config']) ?? const <String, Object?>{};
  }

  /// `POST /api/v1/mods/{id}/config`，body `{"config": {…}}`。
  ///
  /// **必须显式带 `Content-Type: application/json`**：服务端对 mutating 请求
  /// 校验 Content-Type 与 loopback Origin（浏览器会自动带 Origin；
  /// Content-Type 得由客户端给，缺了就是 415/403）。
  Future<ModConfigResult> setConfig(
    String id,
    Map<String, Object?> config,
  ) async {
    final http.Response response = await _guard(
      () => _client.post(
        _uri('/api/v1/mods/${Uri.encodeComponent(id)}/config'),
        headers: const <String, String>{'Content-Type': 'application/json'},
        body: jsonEncode(<String, Object?>{'config': config}),
      ),
    );
    if (response.statusCode != 200) throw _error(response);
    final Map<String, Object?> body = _decode(response.body);
    return ModConfigResult(
      ok: body['ok'] != false,
      restarted: body['restarted'] == true,
      enabled: body['enabled'] is bool ? body['enabled']! as bool : null,
    );
  }

  /// `GET /api/v1/mods/{id}/state`：Mod 的**只读运行态**（Wave 3 起前端消费）。
  ///
  /// 三种响应刻意分开（host 契约见 `mods_routes.rs::handle_mod_state_get`）：
  /// - `200` → [`ModStateResult`]；
  /// - `404 not_found` → 这个 id **不在注册表**；
  /// - `503 state_unavailable` → 在册但**当前**读不到：未启用 / 未实现
  ///   `state_json` / Mod worker 正持 runtime 锁。
  ///
  /// 两种失败都抛 `ApiException`，`code` 原样透传——界面据此说「暂时读不到」
  /// 而**不是**「这个 Mod 不存在」（两者对用户的处置完全不同）。
  /// 只读 GET：不校验 Origin、不需要 `Content-Type`。
  Future<ModStateResult> state(String id) async {
    final http.Response response = await _guard(
      () => _client.get(_uri('/api/v1/mods/${Uri.encodeComponent(id)}/state')),
    );
    if (response.statusCode != 200) throw _error(response);
    return ModStateResult.fromJson(_decode(response.body));
  }

  /// `POST /api/v1/mods/{id}/command`（产品级加强波次）——一次性动作通道。
  ///
  /// `command` 是稳定字符串（各 Mod 自定，如 `clear`）；`args` 缺省 `{}`。
  /// 三种失败刻意分开（host 契约见 `mods_routes.rs`）：
  /// - `404 not_found` → 这个 id 不在注册表；
  /// - `409 unsupported_command` / `command_failed` → Mod 不认识这条命令 / 执行失败；
  /// - `503 command_unavailable` → 未启用或 Mod worker 正忙，**可重试**。
  ///
  /// mutating 请求：必须带 `Content-Type: application/json`（Origin 由浏览器自动带）。
  Future<ModCommandResult> command(
    String id,
    String command, {
    Map<String, Object?> args = const <String, Object?>{},
  }) async {
    final http.Response response = await _guard(
      () => _client.post(
        _uri('/api/v1/mods/${Uri.encodeComponent(id)}/command'),
        headers: const <String, String>{'Content-Type': 'application/json'},
        body: jsonEncode(<String, Object?>{'command': command, 'args': args}),
      ),
    );
    if (response.statusCode != 200) throw _error(response);
    final Map<String, Object?> body = _decode(response.body);
    return ModCommandResult(
      ok: body['ok'] != false,
      result: _obj(body['result']) ?? const <String, Object?>{},
    );
  }

  Future<http.Response> _guard(Future<http.Response> Function() run) async {
    try {
      return await run();
    } catch (error) {
      throw ApiException('network_error', '无法连接后端：$error');
    }
  }

  ApiException _error(http.Response response) {
    final Map<String, Object?> body = _decode(response.body);
    final Object? error = body['error'];
    if (error is Map) {
      return ApiException(
        _str(error['code']).isEmpty ? 'error' : _str(error['code']),
        _str(error['message']),
        status: response.statusCode,
      );
    }
    return ApiException(
      'http_${response.statusCode}',
      response.body.isEmpty ? '请求失败' : response.body,
      status: response.statusCode,
    );
  }

  void dispose() => _client.close();
}

String _normalize(String raw) {
  var value = raw.trim();
  while (value.endsWith('/')) {
    value = value.substring(0, value.length - 1);
  }
  return value.isEmpty ? 'http://127.0.0.1:18080' : value;
}

Map<String, Object?> _decode(String body) {
  try {
    final Object? decoded = jsonDecode(body);
    if (decoded is Map) return _stringKeys(decoded);
  } catch (_) {
    // 坏 JSON → 空对象。
  }
  return const <String, Object?>{};
}

Map<String, Object?>? _obj(Object? value) {
  if (value is! Map) return null;
  return _stringKeys(value);
}

Map<String, Object?> _stringKeys(Map<Object?, Object?> raw) {
  final Map<String, Object?> out = <String, Object?>{};
  raw.forEach((Object? k, Object? v) {
    if (k is String) out[k] = v;
  });
  return out;
}

String _str(Object? value) => value is String ? value : '';
int _int(Object? value) => value is num ? value.toInt() : 0;
