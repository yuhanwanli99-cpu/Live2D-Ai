import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';

import '../api/models_api.dart';
import '../design/tokens.dart';

class SessionModelsDialog extends StatefulWidget {
  const SessionModelsDialog({required this.models, super.key});

  final ModelsApi models;

  @override
  State<SessionModelsDialog> createState() => _SessionModelsDialogState();
}

class _SessionModelsDialogState extends State<SessionModelsDialog> {
  List<ModelInfo> _models = const <ModelInfo>[];
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  Future<void> _refresh() => _run(() async {
    _models = await widget.models.list();
  });

  Future<void> _run(Future<void> Function() action) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await action();
    } catch (error) {
      _error = error.toString();
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _import() => _run(() async {
    final XFile? file = await openFile(
      acceptedTypeGroups: const <XTypeGroup>[
        XTypeGroup(label: 'Live2D Cubism', extensions: <String>['json']),
      ],
    );
    if (file == null) return;
    if (!file.name.toLowerCase().endsWith('.model3.json')) {
      throw const FormatException('请选择皮套目录中的 .model3.json 文件');
    }
    final String id = await widget.models.importLocal(file.path);
    try {
      await widget.models.activate(id);
    } finally {
      _models = await widget.models.list();
    }
  });

  Future<void> _activate(ModelInfo model) => _run(() async {
    await widget.models.activate(model.id);
    _models = await widget.models.list();
  });

  Future<void> _deactivate() => _run(() async {
    await widget.models.deactivate();
    _models = await widget.models.list();
  });

  Future<void> _remove(ModelInfo model) async {
    final bool? confirmed = await showDialog<bool>(
      context: context,
      builder: (BuildContext context) => AlertDialog(
        title: const Text('从皮套库移除？'),
        content: Text('将移除「${model.displayName}」的登记，原始模型文件会保留。'),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            child: const Text('移除'),
          ),
        ],
      ),
    );
    if (confirmed != true || !mounted) return;
    await _run(() async {
      if (model.active) {
        await widget.models.deactivate();
      }
      try {
        await widget.models.remove(model.id);
      } finally {
        _models = await widget.models.list();
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final TextTheme text = Theme.of(context).textTheme;
    final ColorScheme colors = Theme.of(context).colorScheme;
    return PopScope(
      canPop: !_busy,
      child: AlertDialog(
        icon: const Icon(Icons.face_retouching_natural_outlined),
        title: const Text('皮套库'),
        content: SizedBox(
          width: 480,
          child: SingleChildScrollView(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                Text(
                  '解压模型，再选择目录中的 .model3.json。请保留它旁边的贴图和关联文件。',
                  style: text.bodyMedium,
                ),
                const SizedBox(height: Space.s3),
                if (_busy) const LinearProgressIndicator(),
                if (_error case final String error) ...<Widget>[
                  SelectableText(
                    error,
                    style: text.bodyMedium?.copyWith(color: colors.error),
                  ),
                  Align(
                    alignment: Alignment.centerLeft,
                    child: TextButton(
                      onPressed: _busy ? null : _refresh,
                      child: const Text('刷新列表'),
                    ),
                  ),
                ],
                if (_models.isEmpty && !_busy && _error == null)
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: Space.s4),
                    child: Text('还没有皮套', style: text.titleMedium),
                  ),
                for (final ModelInfo model in _models)
                  ListTile(
                    contentPadding: EdgeInsets.zero,
                    leading: Icon(
                      model.active
                          ? Icons.check_circle_outline
                          : Icons.person_outline,
                    ),
                    title: Text(
                      model.displayName.isEmpty ? model.id : model.displayName,
                    ),
                    subtitle: Text(model.active ? '当前皮套' : model.humanSize),
                    onTap: _busy || model.active
                        ? null
                        : () {
                            _activate(model);
                          },
                    trailing: PopupMenuButton<String>(
                      enabled: !_busy,
                      onSelected: (String value) {
                        switch (value) {
                          case 'activate':
                            _activate(model);
                          case 'deactivate':
                            _deactivate();
                          case 'remove':
                            _remove(model);
                        }
                      },
                      itemBuilder: (BuildContext context) =>
                          <PopupMenuEntry<String>>[
                            if (model.active)
                              const PopupMenuItem<String>(
                                value: 'deactivate',
                                child: Text('停用'),
                              )
                            else
                              const PopupMenuItem<String>(
                                value: 'activate',
                                child: Text('使用'),
                              ),
                            if (!model.builtin)
                              const PopupMenuItem<String>(
                                value: 'remove',
                                child: Text('移除'),
                              ),
                          ],
                    ),
                  ),
              ],
            ),
          ),
        ),
        actions: <Widget>[
          TextButton(
            onPressed: _busy ? null : () => Navigator.pop(context),
            child: const Text('完成'),
          ),
          FilledButton.icon(
            onPressed: _busy ? null : _import,
            icon: const Icon(Icons.add),
            label: const Text('导入并使用'),
          ),
        ],
      ),
    );
  }
}
