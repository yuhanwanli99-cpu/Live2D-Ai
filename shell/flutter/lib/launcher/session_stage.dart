import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';

import '../design/tokens.dart';
import '../ui/background_logic.dart';
import '../ui/background_patterns.dart';
import '../ui/theme.dart';
import 'session_appearance.dart';

class SessionStage extends StatefulWidget {
  const SessionStage({
    required this.appearance,
    required this.avatar,
    required this.ready,
    required this.label,
    this.overlay,
    this.fps,
    super.key,
  });

  final SessionAppearance appearance;
  final Widget avatar;
  final bool ready;
  final String label;
  final Widget? overlay;
  final ValueListenable<int?>? fps;

  @override
  State<SessionStage> createState() => _SessionStageState();
}

class _SessionStageState extends State<SessionStage> {
  double _zoom = 1;
  Offset _offset = Offset.zero;

  @override
  void didUpdateWidget(SessionStage oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!widget.ready && oldWidget.ready) {
      _zoom = 1;
      _offset = Offset.zero;
    }
  }

  void _scale(double ratio) =>
      setState(() => _zoom = (_zoom * ratio).clamp(0.55, 2.10));

  void _reset() => setState(() {
    _zoom = 1;
    _offset = Offset.zero;
  });

  @override
  Widget build(BuildContext context) {
    final AppPalette palette = appPaletteOf(context);
    final AppColors colors = appColorsOf(context);
    final TextTheme text = Theme.of(context).textTheme;
    final SessionAppearance appearance = widget.appearance;
    final int? pattern = appearance.backdrop.pattern;
    return DecoratedBox(
      decoration: BoxDecoration(
        border: Border.all(color: colors.hairline),
        borderRadius: BorderRadius.circular(AppRadius.xl),
      ),
      child: Padding(
        padding: const EdgeInsets.all(OpticalNudge.hair),
        child: ClipRRect(
          borderRadius: BorderRadius.circular(AppRadius.xl),
          child: LayoutBuilder(
            builder: (BuildContext context, BoxConstraints limits) {
              final bool room = limits.maxHeight > 168;
              // The host's landscape image fits width in a portrait pane.
              // Enlarge just enough to use the available height while keeping a safe margin.
              final double framing = (limits.maxHeight * 1.36 / limits.maxWidth)
                  .clamp(1.0, 1.55);
              return Stack(
                fit: StackFit.expand,
                children: <Widget>[
                  ColoredBox(color: palette.stage),
                  if (pattern != null)
                    RepaintBoundary(
                      child: CustomPaint(
                        painter: BackgroundPatternPainter(
                          id: pattern,
                          colors: patternColorsFor(pattern, palette),
                        ),
                      ),
                    ),
                  if (appearance.imagePath case final String path)
                    RepaintBoundary(
                      child: Opacity(
                        opacity: appearance.imageOpacity,
                        child: Image.file(
                          File(path),
                          fit: BoxFit.cover,
                          cacheWidth: 1600,
                          errorBuilder: (
                            BuildContext context,
                            Object error,
                            StackTrace? _,
                          ) => const SizedBox.shrink(),
                        ),
                      ),
                    ),
                  Listener(
                    onPointerSignal: widget.ready
                        ? (PointerSignalEvent event) {
                            if (event is PointerScrollEvent &&
                                event.scrollDelta.dy != 0) {
                              _scale(event.scrollDelta.dy < 0 ? 1.1 : 1 / 1.1);
                            }
                          }
                        : null,
                    child: GestureDetector(
                      behavior: HitTestBehavior.opaque,
                      onDoubleTap: widget.ready ? _reset : null,
                      onPanUpdate: widget.ready
                          ? (DragUpdateDetails details) {
                              setState(() {
                                final Offset moved = _offset + details.delta;
                                _offset = Offset(
                                  moved.dx.clamp(
                                    -limits.maxWidth / 2,
                                    limits.maxWidth / 2,
                                  ),
                                  moved.dy.clamp(
                                    -limits.maxHeight / 2,
                                    limits.maxHeight / 2,
                                  ),
                                );
                              });
                            }
                          : null,
                      child: Transform.translate(
                        offset: _offset,
                        child: Transform.scale(
                          scale: framing * _zoom,
                          child: RepaintBoundary(child: widget.avatar),
                        ),
                      ),
                    ),
                  ),
                  if (room)
                    Positioned(
                      top: Space.s3,
                      left: Space.s3,
                      right: Space.s3,
                      child: Row(
                        children: <Widget>[
                          Flexible(child: _badge(colors, text, widget.label)),
                          if (widget.fps case final ValueListenable<int?> fps)
                            ValueListenableBuilder<int?>(
                              valueListenable: fps,
                              builder:
                                  (
                                    BuildContext context,
                                    int? value,
                                    Widget? child,
                                  ) {
                                    if (value == null) {
                                      return const SizedBox.shrink();
                                    }
                                    return Padding(
                                      padding: const EdgeInsets.only(
                                        left: Space.s1,
                                      ),
                                      child: _badge(colors, text, '$value FPS'),
                                    );
                                  },
                            ),
                        ],
                      ),
                    ),
                  if (widget.overlay case final Widget overlay) overlay,
                  if (widget.ready && room)
                    Positioned(
                      bottom: Space.s3,
                      right: Space.s3,
                      child: DecoratedBox(
                        decoration: BoxDecoration(
                          color: colors.glassScrim,
                          border: Border.all(color: colors.hairline),
                          borderRadius: BorderRadius.circular(AppRadius.pill),
                        ),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: <Widget>[
                            IconButton(
                              tooltip: '缩小舞台',
                              onPressed: () => _scale(1 / 1.1),
                              icon: const Icon(Icons.remove),
                            ),
                            Text(
                              '${(_zoom * 100).round()}%',
                              style: text.labelMedium,
                            ),
                            IconButton(
                              tooltip: '放大舞台',
                              onPressed: () => _scale(1.1),
                              icon: const Icon(Icons.add),
                            ),
                            IconButton(
                              tooltip: '复位舞台',
                              onPressed: _reset,
                              icon: const Icon(
                                Icons.center_focus_strong_outlined,
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                ],
              );
            },
          ),
        ),
      ),
    );
  }

  Widget _badge(AppColors colors, TextTheme text, String label) => DecoratedBox(
    decoration: BoxDecoration(
      color: colors.glassScrim,
      borderRadius: BorderRadius.circular(AppRadius.pill),
      border: Border.all(color: colors.hairline),
    ),
    child: Padding(
      padding: const EdgeInsets.symmetric(
        horizontal: Space.s3,
        vertical: Space.s2,
      ),
      child: Text(
        label,
        style: text.labelMedium,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
      ),
    ),
  );
}
