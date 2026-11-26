/// 启动器碰进程和本机端口的窄接口。测试用假实现，不拉真进程。
library;

import 'instance_record.dart';

/// 一次拉起的结果。输出由调用方在进程退出后读全。
class StartedHost {
  const StartedHost({
    required this.pid,
    required this.exePath,
    required this.output,
  });

  final int pid;
  final String exePath;
  final String Function() output;

  static StartedHost fromRecord(InstanceRecord record) {
    return StartedHost(
      pid: record.pid,
      exePath: record.exePath,
      output: () => '',
    );
  }
}

/// 拉起、探活、结束。结束只针对调用方给出的 pid。
abstract class HostProcessPort {
  Future<StartedHost> start({required String exePath, required int port});

  Future<bool> isAlive(int pid);

  Future<void> stop(int pid);
}

/// 就绪：现有 `GET /api/v1/app/status` 成功。
abstract class ReadyProbe {
  Future<bool> isReady(int port);
}

/// 端口上已有监听时，给一句能放进窗口的原因。没人听则返回 null。
abstract class OccupantLookup {
  Future<String?> describe(int port);
}

/// pid / 端口 / exe 的那一个小文件。
abstract class InstanceStore {
  Future<InstanceRecord?> read();

  Future<void> write(InstanceRecord record);

  Future<void> clear();
}

/// 宿主可执行文件放哪。产品路径是启动器旁边。
abstract class HostLocator {
  Future<String?> findExe();
}

/// 内存记录，测试和「配置目录不存在」之外的单测用。
class MemoryInstanceStore implements InstanceStore {
  InstanceRecord? record;

  @override
  Future<void> clear() async {
    record = null;
  }

  @override
  Future<InstanceRecord?> read() async => record;

  @override
  Future<void> write(InstanceRecord record) async {
    this.record = record;
  }
}

/// 配置目录选不出来时，不许把记录写到相对路径。
class UnavailableInstanceStore implements InstanceStore {
  @override
  Future<void> clear() async {}

  @override
  Future<InstanceRecord?> read() async => null;

  @override
  Future<void> write(InstanceRecord record) {
    throw StateError('无法确定配置目录');
  }
}
