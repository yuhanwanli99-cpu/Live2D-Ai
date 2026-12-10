/// Windows 进程身份、存活和监听端口查询。
library;

import 'dart:ffi';

import 'port_listen.dart';

class WindowsProcess {
  static final _kernel = DynamicLibrary.open('kernel32.dll');
  static final _heapLibrary = DynamicLibrary.open('msvcrt.dll');
  static final _tcpLibrary = DynamicLibrary.open('iphlpapi.dll');

  static final _open = _kernel
      .lookupFunction<
        IntPtr Function(Uint32, Int32, Uint32),
        int Function(int, int, int)
      >('OpenProcess');
  static final _wait = _kernel
      .lookupFunction<Uint32 Function(IntPtr, Uint32), int Function(int, int)>(
        'WaitForSingleObject',
      );
  static final _close = _kernel
      .lookupFunction<Int32 Function(IntPtr), int Function(int)>('CloseHandle');
  static final _terminate = _kernel
      .lookupFunction<Int32 Function(IntPtr, Uint32), int Function(int, int)>(
        'TerminateProcess',
      );
  static final _exitCode = _kernel
      .lookupFunction<
        Int32 Function(IntPtr, Pointer<Uint32>),
        int Function(int, Pointer<Uint32>)
      >('GetExitCodeProcess');
  static final _times = _kernel
      .lookupFunction<
        Int32 Function(
          IntPtr,
          Pointer<Uint64>,
          Pointer<Uint64>,
          Pointer<Uint64>,
          Pointer<Uint64>,
        ),
        int Function(
          int,
          Pointer<Uint64>,
          Pointer<Uint64>,
          Pointer<Uint64>,
          Pointer<Uint64>,
        )
      >('GetProcessTimes');
  static final _path = _kernel
      .lookupFunction<
        Int32 Function(IntPtr, Uint32, Pointer<Uint16>, Pointer<Uint32>),
        int Function(int, int, Pointer<Uint16>, Pointer<Uint32>)
      >('QueryFullProcessImageNameW');
  static final _alloc = _heapLibrary
      .lookupFunction<
        Pointer<Void> Function(IntPtr, IntPtr),
        Pointer<Void> Function(int, int)
      >('calloc');
  static final _free = _heapLibrary
      .lookupFunction<
        Void Function(Pointer<Void>),
        void Function(Pointer<Void>)
      >('free');
  static final _tcp = _tcpLibrary
      .lookupFunction<
        Uint32 Function(
          Pointer<Void>,
          Pointer<Uint32>,
          Int32,
          Uint32,
          Int32,
          Uint32,
        ),
        int Function(Pointer<Void>, Pointer<Uint32>, int, int, int, int)
      >('GetExtendedTcpTable');

  static const _synchronize = 0x00100000;
  static const _query = 0x1000;
  static const _terminateAccess = 1;
  static const _waitTimeout = 258;

  static int openForExitCode(int pid) => _open(_query | _synchronize, 0, pid);

  static void close(int handle) {
    if (handle != 0) _close(handle);
  }

  static int? exitCode(int handle) {
    if (handle == 0 || _wait(handle, 0) != 0) return null;
    final code = _alloc(1, 4).cast<Uint32>();
    if (code == nullptr) return null;
    try {
      return _exitCode(handle, code) == 0 ? null : code.value;
    } finally {
      _free(code.cast());
    }
  }

  static bool isAlive(int pid) {
    if (pid <= 0) return false;
    final handle = _open(_synchronize, 0, pid);
    if (handle == 0) return false;
    try {
      return _wait(handle, 0) == _waitTimeout;
    } finally {
      _close(handle);
    }
  }

  static String? imagePath(int pid) {
    if (pid <= 0) return null;
    final handle = _open(_query | _synchronize, 0, pid);
    if (handle == 0) return null;
    try {
      return _wait(handle, 0) == _waitTimeout ? _imagePath(handle) : null;
    } finally {
      _close(handle);
    }
  }

  static int? birth(int pid) {
    final handle = openForExitCode(pid);
    if (handle == 0) return null;
    try {
      return _birth(handle);
    } finally {
      close(handle);
    }
  }

  static int? _birth(int handle) {
    final times = _alloc(4, sizeOf<Uint64>()).cast<Uint64>();
    if (times == nullptr) return null;
    try {
      return _times(handle, times, times + 1, times + 2, times + 3) == 0
          ? null
          : times.value;
    } finally {
      _free(times.cast());
    }
  }

  /// 在同一个内核句柄上核对路径并结束进程，避免 PID 在中途被复用。
  static bool stopOwned(int pid, int? birth, bool Function(String) matches) {
    final handle = _open(_query | _synchronize | _terminateAccess, 0, pid);
    if (handle == 0) return !isAlive(pid);
    try {
      if (_wait(handle, 0) != _waitTimeout) return true;
      if (birth != null && _birth(handle) != birth) return true;
      final path = _imagePath(handle);
      return path != null && matches(path) && _terminate(handle, 1) != 0;
    } finally {
      _close(handle);
    }
  }

  static String? _imagePath(int handle) {
    const capacity = 32768;
    final buffer = _alloc(capacity, 2).cast<Uint16>();
    final size = _alloc(1, 4).cast<Uint32>();
    try {
      if (buffer == nullptr || size == nullptr) return null;
      size.value = capacity;
      if (_path(handle, 0, buffer, size) == 0) return null;
      return String.fromCharCodes(buffer.asTypedList(size.value));
    } finally {
      _free(buffer.cast());
      _free(size.cast());
    }
  }

  static ListenerHit? listener(int port) {
    const afInet = 2;
    const ownerPidListener = 3;
    const insufficientBuffer = 122;
    final size = _alloc(1, 4).cast<Uint32>();
    Pointer<Void> table = nullptr;
    try {
      if (size == nullptr) return null;
      for (var attempt = 0; attempt < 4; attempt++) {
        final capacity = size.value;
        final result = _tcp(table, size, 0, afInet, ownerPidListener, 0);
        if (result == 0 && table != nullptr) {
          final rows = table.cast<Uint32>();
          final count = rows[0];
          const rowWords = 6;
          if (4 + count * rowWords * 4 > capacity) return null;
          ListenerHit? wildcard;
          for (var row = 0; row < count; row++) {
            final offset = 1 + row * rowWords;
            final address = rows[offset + 1];
            final rawPort = rows[offset + 2];
            if (((rawPort & 0xff) << 8 | (rawPort >> 8) & 0xff) != port) {
              continue;
            }
            final pid = rows[offset + 5];
            if (address == 0x0100007f) {
              return ListenerHit(address: '127.0.0.1', port: port, pid: pid);
            }
            if (address == 0) {
              wildcard = ListenerHit(address: '0.0.0.0', port: port, pid: pid);
            }
          }
          return wildcard;
        }
        if (result != insufficientBuffer || size.value == 0) return null;
        _free(table);
        table = _alloc(size.value, 1);
        if (table == nullptr) return null;
      }
      return null;
    } finally {
      _free(table);
      _free(size.cast());
    }
  }
}
