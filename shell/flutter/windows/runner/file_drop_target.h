#ifndef RUNNER_FILE_DROP_TARGET_H_
#define RUNNER_FILE_DROP_TARGET_H_

#include <flutter/binary_messenger.h>
#include <windows.h>

class FileDropTarget {
 public:
  FileDropTarget(HWND window, flutter::BinaryMessenger* messenger);
  ~FileDropTarget();

  FileDropTarget(const FileDropTarget&) = delete;
  FileDropTarget& operator=(const FileDropTarget&) = delete;

 private:
  HWND registered_window_ = nullptr;
};

#endif
