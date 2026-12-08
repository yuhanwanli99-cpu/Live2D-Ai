import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../design/tokens.dart';
import '../ui/theme.dart';
import 'session_client.dart';

class SessionChatPanel extends StatelessWidget {
  const SessionChatPanel({
    required this.controller,
    required this.scroll,
    required this.input,
    required this.focus,
    required this.compact,
    required this.sending,
    required this.canStop,
    required this.onSend,
    required this.onStop,
    this.onSessions,
    super.key,
  });

  final SessionController controller;
  final ScrollController scroll;
  final TextEditingController input;
  final FocusNode focus;
  final bool compact;
  final bool sending;
  final bool canStop;
  final VoidCallback onSend;
  final VoidCallback onStop;
  final VoidCallback? onSessions;

  @override
  Widget build(BuildContext context) {
    final AppPalette palette = appPaletteOf(context);
    final AppColors colors = appColorsOf(context);
    final TextTheme text = Theme.of(context).textTheme;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: palette.surface,
        border: Border.all(color: colors.hairline),
        borderRadius: BorderRadius.circular(AppRadius.xl),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          if (!compact)
            Padding(
              padding: const EdgeInsets.fromLTRB(
                Space.s4,
                Space.s2,
                Space.s2,
                Space.s1,
              ),
              child: Row(
                children: <Widget>[
                  Icon(Icons.chat_bubble_outline, color: palette.accent),
                  const SizedBox(width: Space.s2),
                  Expanded(
                    child: Text(
                      controller.sessions.active?.displayTitle ?? '对话',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: text.titleMedium,
                    ),
                  ),
                  if (onSessions != null)
                    IconButton(
                      tooltip: '会话列表',
                      onPressed: onSessions,
                      icon: const Icon(Icons.history_rounded),
                    ),
                ],
              ),
            ),
          if (!compact)
            Divider(height: OpticalNudge.hair, color: colors.hairline),
          Expanded(child: _transcript(context, palette, colors)),
          Padding(
            padding: EdgeInsets.fromLTRB(
              compact ? Space.s2 : Space.s3,
              Space.s1,
              compact ? Space.s2 : Space.s3,
              compact ? Space.s2 : Space.s3,
            ),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.end,
              children: <Widget>[
                Expanded(
                  child: TextField(
                    focusNode: focus,
                    controller: input,
                    textInputAction: TextInputAction.send,
                    onSubmitted: (_) => onSend(),
                    decoration: const InputDecoration(
                      hintText: '输入消息，回车发送',
                      isDense: true,
                    ),
                  ),
                ),
                const SizedBox(width: Space.s2),
                if (canStop)
                  IconButton.filledTonal(
                    onPressed: onStop,
                    tooltip: '停止',
                    icon: const Icon(Icons.stop_rounded),
                  )
                else
                  FilledButton(
                    onPressed: controller.connected && !sending ? onSend : null,
                    child: const Text('发送'),
                  ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _transcript(
    BuildContext context,
    AppPalette palette,
    AppColors colors,
  ) {
    final TextTheme text = Theme.of(context).textTheme;
    final List<ChatLine> lines = controller.lines;
    final bool partial =
        controller.assistant.isNotEmpty || controller.reasoning.isNotEmpty;
    if (lines.isEmpty && !partial && !controller.busy) {
      return Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(Space.s3),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              if (!compact)
                Padding(
                  padding: const EdgeInsets.only(bottom: Space.s3),
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      color: palette.surfaceAlt,
                      borderRadius: BorderRadius.circular(AppRadius.lg),
                    ),
                    child: Padding(
                      padding: const EdgeInsets.all(Space.s3),
                      child: Icon(Icons.forum_outlined, color: palette.accent),
                    ),
                  ),
                ),
              Text(
                '输入一句话开始对话。',
                style: compact ? text.bodyMedium : text.titleSmall,
                textAlign: TextAlign.center,
              ),
            ],
          ),
        ),
      );
    }
    return SelectionArea(
      child: ListView.builder(
        controller: scroll,
        keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.manual,
        padding: const EdgeInsets.symmetric(
          horizontal: Space.s3,
          vertical: Space.s3,
        ),
        itemCount: lines.length + (partial || controller.busy ? 1 : 0),
        itemBuilder: (BuildContext context, int index) {
          if (index < lines.length) {
            return _message(
              context,
              palette,
              colors,
              lines[index],
              live: false,
            );
          }
          if (partial) {
            return _message(
              context,
              palette,
              colors,
              ChatLine(
                role: 'assistant',
                text: controller.assistant.isEmpty
                    ? '正在回复…'
                    : controller.assistant +
                          (controller.incomplete ? '（未收尾）' : ''),
                reasoning: controller.reasoning,
              ),
              live: controller.busy,
            );
          }
          return Padding(
            padding: const EdgeInsets.symmetric(horizontal: Space.s2),
            child: Text(
              '正在回复…',
              style: text.bodySmall?.copyWith(color: colors.contentMuted),
            ),
          );
        },
      ),
    );
  }

  Widget _message(
    BuildContext context,
    AppPalette palette,
    AppColors colors,
    ChatLine line, {
    required bool live,
  }) {
    final bool self = line.role == 'user';
    final TextTheme text = Theme.of(context).textTheme;
    return Padding(
      padding: const EdgeInsets.only(bottom: Space.s3),
      child: Column(
        crossAxisAlignment: self
            ? CrossAxisAlignment.end
            : CrossAxisAlignment.start,
        children: <Widget>[
          Row(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Text(
                self ? '我' : 'Live2D-Ai',
                style: text.labelSmall?.copyWith(color: colors.contentMuted),
              ),
              if (!live)
                IconButton(
                  tooltip: '复制消息',
                  visualDensity: VisualDensity.compact,
                  onPressed: () =>
                      Clipboard.setData(ClipboardData(text: line.text)),
                  icon: Icon(
                    Icons.copy_outlined,
                    size: Space.s4,
                    color: colors.contentMuted,
                  ),
                ),
            ],
          ),
          Container(
            constraints: const BoxConstraints(maxWidth: 460),
            padding: const EdgeInsets.symmetric(
              horizontal: Space.s3,
              vertical: Space.s2,
            ),
            decoration: BoxDecoration(
              color: self ? palette.accent : palette.surfaceAlt,
              borderRadius: BorderRadius.circular(AppRadius.md),
            ),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                if (line.reasoning.isNotEmpty)
                  ExpansionTile(
                    dense: true,
                    tilePadding: EdgeInsets.zero,
                    childrenPadding: const EdgeInsets.only(bottom: Space.s2),
                    title: const Text('思考过程'),
                    children: <Widget>[
                      Align(
                        alignment: Alignment.centerLeft,
                        child: Text(line.reasoning, style: text.bodySmall),
                      ),
                    ],
                  ),
                Text(
                  line.text,
                  style: text.bodyMedium?.copyWith(
                    color: self ? palette.onAccent : palette.ink,
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
