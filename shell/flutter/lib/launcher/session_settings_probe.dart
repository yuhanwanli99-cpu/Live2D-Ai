import 'package:flutter/material.dart';

import '../api/settings_models.dart';
import '../design/tokens.dart';
import '../ui/inline_notice.dart';

class SessionSettingsProbe extends StatefulWidget {
  const SessionSettingsProbe({
    required this.label,
    required this.enabled,
    required this.run,
    super.key,
  });

  final String label;
  final bool enabled;
  final Future<SettingsTestOutcome> Function() run;

  @override
  State<SessionSettingsProbe> createState() => _SessionSettingsProbeState();
}

class _SessionSettingsProbeState extends State<SessionSettingsProbe> {
  bool _pending = false;
  String? _result;
  bool _ok = false;

  Future<void> _run() async {
    setState(() {
      _pending = true;
      _result = null;
    });
    try {
      final SettingsTestOutcome outcome = await widget.run();
      if (!mounted) return;
      _ok = outcome.ok;
      _result = outcome.ok
          ? <String>[
              '连接成功',
              if (outcome.latencyMs case final int value) '$value ms',
              if (outcome.note case final String note) note,
            ].join(' · ')
          : <String>[
              outcome.errorCode ?? '连接失败',
              if (outcome.errorMessage case final String message) message,
            ].join(' · ');
    } catch (error) {
      if (!mounted) return;
      _ok = false;
      _result = '$error';
    } finally {
      if (mounted) setState(() => _pending = false);
    }
  }

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: <Widget>[
      Tooltip(
        message: '测试宿主已保存的服务地址和凭据。',
        child: OutlinedButton.icon(
          onPressed: widget.enabled && !_pending ? _run : null,
          icon: const Icon(Icons.network_check_outlined),
          label: Text(_pending ? '正在测试' : widget.label),
        ),
      ),
      if (_result case final String result) ...<Widget>[
        const SizedBox(height: Space.s2),
        InlineNotice(
          message: result,
          severity: _ok ? NoticeSeverity.info : NoticeSeverity.danger,
          dense: true,
        ),
      ],
    ],
  );
}
