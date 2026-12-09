#ifndef RUNNER_WAV_RECORDER_H_
#define RUNNER_WAV_RECORDER_H_

#include <windows.h>
#include <mmsystem.h>

#include <flutter/method_channel.h>

class WavRecorder {
 public:
  explicit WavRecorder(flutter::BinaryMessenger* messenger);
  ~WavRecorder();

 private:
  MMRESULT Start();
  DWORD Stop();

  HWAVEIN input_ = nullptr;
  WAVEHDR header_{};
  std::vector<uint8_t> pcm_;
  flutter::MethodChannel<flutter::EncodableValue> channel_;
};

#endif
