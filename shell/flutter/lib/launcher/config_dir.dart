/// 宿主配置目录的纯选择，口径对齐 `config_paths.rs`。
///
/// 优先级：XDG_CONFIG_HOME、HOME、宿主 exe 目录、APPDATA、LOCALAPPDATA。
/// 每一项都是绝对路径。全不可写时退回第一个候选，不发明第二套数据根。
library;

/// 记录文件名。放在选中的配置目录里，不另开用户目录。
const String instanceFileName = 'launcher-host.json';

/// 启动器拉起宿主时用的缺省端口，与宿主 `DEFAULT_HTTP_PORT` 相同。
const int defaultHostPort = 18080;

String? chooseConfigDir({
  String? exePath,
  required Map<String, String> env,
  required bool Function(String dir) writable,
}) {
  final List<String> candidates = configDirCandidates(
    exePath: exePath,
    env: env,
  );
  if (candidates.isEmpty) return null;
  for (final String dir in candidates) {
    if (writable(dir)) return dir;
  }
  return candidates.first;
}

List<String> configDirCandidates({
  String? exePath,
  required Map<String, String> env,
}) {
  final List<String> out = <String>[];
  void push(String dir) {
    final String normalized = dir.replaceAll('\\', '/');
    if (!out.contains(normalized)) out.add(normalized);
  }

  final String? xdg = _envDir(env, 'XDG_CONFIG_HOME');
  if (xdg != null) push('$xdg/live2d-ai');
  final String? home = _envDir(env, 'HOME');
  if (home != null) push('$home/.config/live2d-ai');
  if (exePath != null && !isWslNetworkPath(exePath)) {
    final String? dir = parentDir(exePath);
    if (dir != null && isAbsoluteAnchor(dir)) push(dir);
  }
  final String? appData = _envDir(env, 'APPDATA');
  if (appData != null) push('$appData/live2d-ai');
  final String? localAppData = _envDir(env, 'LOCALAPPDATA');
  if (localAppData != null) push('$localAppData/live2d-ai');
  return out;
}

String instanceFilePath(String configDir) {
  final String dir = configDir.replaceAll('\\', '/');
  final String slash = dir.endsWith('/') ? '' : '/';
  return '$dir$slash$instanceFileName';
}

bool isWslNetworkPath(String path) {
  final String text = path.replaceAll('\\', '/').toLowerCase();
  return text.startsWith('//wsl\$/') || text.startsWith('//wsl.localhost/');
}

bool isAbsoluteAnchor(String path) {
  final String text = path.replaceAll('\\', '/');
  if (text.startsWith('/')) return true;
  return RegExp(r'^[A-Za-z]:/').hasMatch(text);
}

String? parentDir(String path) {
  final String text = path.replaceAll('\\', '/');
  final int slash = text.lastIndexOf('/');
  if (slash < 0) return null;
  final root = slash == 0 || (slash == 2 && text[1] == ':');
  return text.substring(0, root ? slash + 1 : slash);
}

String? _envDir(Map<String, String> env, String key) {
  final String? value = env[key];
  if (value == null || value.isEmpty) return null;
  final String path = value.replaceAll('\\', '/');
  if (!isAbsoluteAnchor(path)) return null;
  return path;
}

/// 与宿主离线选日志目录的顺序一致。
String? chooseLogDir({
  required String? exePath,
  required Map<String, String> env,
}) {
  final xdg = _envDir(env, 'XDG_DATA_HOME');
  if (xdg != null) return '$xdg/live2d-ai/logs';
  final home = _envDir(env, 'HOME');
  if (home != null) return '$home/.local/share/live2d-ai/logs';
  if (exePath != null && !isWslNetworkPath(exePath)) {
    final dir = parentDir(exePath);
    if (dir != null && isAbsoluteAnchor(dir)) {
      return dir.endsWith('/') ? '${dir}logs' : '$dir/logs';
    }
  }
  final local = _envDir(env, 'LOCALAPPDATA');
  return local == null ? null : '$local/live2d-ai/logs';
}
