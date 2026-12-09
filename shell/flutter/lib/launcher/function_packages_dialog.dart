library;

import 'dart:async';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';

import '../design/tokens.dart';
import '../ui/theme.dart';
import 'function_packages.dart';

Future<void> showFunctionPackagesDialog(
  BuildContext context,
  FunctionPackageInstaller installer,
) async {
  try {
    await showDialog<void>(
      context: context,
      barrierDismissible: false,
      builder: (BuildContext context) =>
          FunctionPackagesDialog(installer: installer),
    );
  } finally {
    installer.close();
  }
}

class FunctionPackagesDialog extends StatefulWidget {
  const FunctionPackagesDialog({
    required this.installer,
    this.pickDirectory = getDirectoryPath,
    super.key,
  });

  final FunctionPackageInstaller installer;
  final Future<String?> Function() pickDirectory;

  @override
  State<FunctionPackagesDialog> createState() => _FunctionPackagesDialogState();
}

class _FunctionPackagesDialogState extends State<FunctionPackagesDialog> {
  List<InstalledFunctionPackage>? _packages;
  String? _selected;
  String? _notice;
  String? _error;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    unawaited(_refresh());
  }

  Future<void> _refresh() => _run(_readPackages);

  Future<void> _readPackages() async {
    final List<InstalledFunctionPackage> packages = await widget.installer
        .listInstalled();
    if (mounted) setState(() => _packages = packages);
  }

  Future<void> _pick() => _run(() async {
    final String? selected = await widget.pickDirectory();
    if (mounted && selected != null) {
      setState(() => _selected = selected);
    }
  });

  Future<void> _install(
    Future<FunctionPackageInstallResult> Function() install,
  ) => _run(() async {
    final FunctionPackageInstallResult result = await install();
    if (!mounted) return;
    setState(() {
      _notice = result.message;
      if (result.installed.isNotEmpty) _selected = null;
    });
    await _readPackages();
  });

  Future<void> _toggle(InstalledFunctionPackage package, bool enabled) =>
      _run(() async {
        try {
          await widget.installer.setEnabled(package, enabled);
        } catch (_) {
          try {
            await _readPackages();
          } catch (_) {
            if (mounted) setState(() => _packages = null);
          }
          rethrow;
        }
        await _readPackages();
      });

  Future<void> _run(Future<void> Function() action) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
      _notice = null;
    });
    try {
      await action();
    } catch (error) {
      if (mounted) setState(() => _error = error.toString());
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final List<InstalledFunctionPackage>? packages = _packages;
    final String? selected = _selected;
    final String? error = _error;
    final String? notice = _notice;
    return PopScope(
      canPop: !_busy,
      child: AlertDialog(
        title: const Text('功能包'),
        scrollable: true,
        content: SizedBox(
          width: 440,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              if (_busy) const LinearProgressIndicator(),
              if (packages != null) ...<Widget>[
                if (packages.isEmpty) const Text('尚未安装功能包'),
                for (final InstalledFunctionPackage package in packages)
                  SwitchListTile(
                    contentPadding: EdgeInsets.zero,
                    title: Text(
                      package.name.isEmpty ? package.id : package.name,
                    ),
                    subtitle: Text(
                      package.reason ??
                          <String>[
                            package.id,
                            if (package.version.isNotEmpty) package.version,
                          ].join('  '),
                    ),
                    value: package.enabled,
                    onChanged: !_busy && (package.selectable || package.enabled)
                        ? (bool enabled) => unawaited(_toggle(package, enabled))
                        : null,
                  ),
              ],
              if (error != null) ...<Widget>[
                const SizedBox(height: Space.s2),
                Semantics(
                  liveRegion: true,
                  child: Text(
                    error,
                    style: TextStyle(
                      color: Theme.of(context).colorScheme.error,
                    ),
                  ),
                ),
              ],
              if (notice != null) ...<Widget>[
                const SizedBox(height: Space.s2),
                Text(notice),
              ],
              const SizedBox(height: Space.s4),
              const Text('请选择含 mod.toml 的已解压目录。安装并启用会运行其中的程序，请确认来源可信。'),
              const SizedBox(height: Space.s2),
              if (selected != null) ...<Widget>[
                SelectableText(selected, style: kAppCodeFont),
                const SizedBox(height: Space.s2),
              ],
              Wrap(
                spacing: Space.s2,
                runSpacing: Space.s2,
                children: <Widget>[
                  OutlinedButton(
                    onPressed: _busy ? null : () => unawaited(_pick()),
                    child: const Text('选择功能包目录'),
                  ),
                  if (selected != null)
                    FilledButton(
                      onPressed: _busy
                          ? null
                          : () => unawaited(
                              _install(
                                () =>
                                    widget.installer.installDirectory(selected),
                              ),
                            ),
                      child: const Text('安装并启用'),
                    ),
                  TextButton(
                    onPressed: _busy
                        ? null
                        : () =>
                              unawaited(_install(widget.installer.installAll)),
                    child: const Text('安装随附功能包'),
                  ),
                ],
              ),
            ],
          ),
        ),
        actions: <Widget>[
          TextButton(
            onPressed: _busy ? null : () => unawaited(_refresh()),
            child: const Text('刷新'),
          ),
          TextButton(
            onPressed: _busy ? null : () => Navigator.of(context).pop(),
            child: const Text('关闭'),
          ),
        ],
      ),
    );
  }
}
