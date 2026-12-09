import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';

final stageRenderDiagnostics = ValueNotifier<StageRenderDiagnostics?>(null);

class StageRenderDiagnostics {
  const StageRenderDiagnostics(this.logicalSize, this.dpr, this.stats);

  final Size logicalSize;
  final double dpr;
  final Map<String, Object?> stats;

  num read(String field) => stats[field] as num? ?? 0;

  List<String> get lines => [
    '舞台 ${logicalSize.width.toStringAsFixed(0)} × '
        '${logicalSize.height.toStringAsFixed(0)}  ·  DPR ${dpr.toStringAsFixed(2)}',
    '出帧 ${read('width')} × ${read('height')} 像素',
    if (stats['targetFps'] != null) '目标 ${read('targetFps')} FPS',
    '宿主 ${read('hostFps').toStringAsFixed(1)} FPS  ·  '
        '纹理 ${read('textureFps').toStringAsFixed(1)} FPS',
    '跳帧 ${read('dropped')}  ·  宿主丢弃 ${read('hostDropped')}  ·  '
        '帧间隔 P95 ${read('p95').toStringAsFixed(1)} ms',
    '读回 ${read('readbackUs').toStringAsFixed(0)} µs  ·  '
        '共享内存复制 ${read('copyUs').toStringAsFixed(0)} µs  ·  '
        '纹理上传调用 ${read('uploadUs').toStringAsFixed(0)} µs',
  ];
}
