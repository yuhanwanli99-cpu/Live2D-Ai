#include "wav_recorder.h"

#include <flutter/standard_method_codec.h>

#include <algorithm>
#include <cstring>

namespace {
constexpr DWORD kSampleRate = 16000;
constexpr DWORD kBytesPerSecond = kSampleRate * 2;
constexpr DWORD kCaptureBytes = kBytesPerSecond * 8;

void Write32(std::vector<uint8_t>& wav, size_t offset, DWORD value) {
  for (size_t i = 0; i < 4; ++i) {
    wav[offset + i] = static_cast<uint8_t>(value >> (i * 8));
  }
}
}  // namespace

WavRecorder::WavRecorder(flutter::BinaryMessenger* messenger)
    : channel_(messenger, "live2d_ai/wav_recorder",
               &flutter::StandardMethodCodec::GetInstance()) {
  channel_.SetMethodCallHandler([this](const auto& call, auto result) {
    if (call.method_name() == "start") {
      const auto status = Start();
      if (status == MMSYSERR_NOERROR) {
        result->Success();
      } else if (status == MMSYSERR_NODRIVER || status == MMSYSERR_BADDEVICEID) {
        result->Error("no_microphone");
      } else {
        result->Error("microphone_unavailable");
      }
    } else if (call.method_name() == "stop") {
      const DWORD bytes = Stop();
      if (!bytes) {
        result->Success();
        return;
      }
      std::vector<uint8_t> wav(44 + static_cast<size_t>(bytes));
      std::memcpy(wav.data(), "RIFF", 4);
      Write32(wav, 4, bytes + 36);
      std::memcpy(wav.data() + 8, "WAVEfmt ", 8);
      Write32(wav, 16, 16);
      wav[20] = 1;
      wav[22] = 1;
      Write32(wav, 24, kSampleRate);
      Write32(wav, 28, kBytesPerSecond);
      wav[32] = 2;
      wav[34] = 16;
      std::memcpy(wav.data() + 36, "data", 4);
      Write32(wav, 40, bytes);
      std::copy_n(pcm_.begin(), bytes, wav.begin() + 44);
      result->Success(flutter::EncodableValue(std::move(wav)));
    } else if (call.method_name() == "cancel") {
      Stop();
      result->Success();
    } else {
      result->NotImplemented();
    }
  });
}

WavRecorder::~WavRecorder() {
  channel_.SetMethodCallHandler(nullptr);
  Stop();
}

MMRESULT WavRecorder::Start() {
  if (input_) return MMSYSERR_ALLOCATED;
  if (!waveInGetNumDevs()) return MMSYSERR_NODRIVER;
  WAVEFORMATEX format{};
  format.wFormatTag = WAVE_FORMAT_PCM;
  format.nChannels = 1;
  format.nSamplesPerSec = kSampleRate;
  format.nAvgBytesPerSec = kBytesPerSecond;
  format.nBlockAlign = 2;
  format.wBitsPerSample = 16;
  auto status = waveInOpen(&input_, WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL);
  if (status != MMSYSERR_NOERROR) {
    input_ = nullptr;
    return status;
  }
  pcm_.resize(kCaptureBytes);
  header_ = {};
  header_.lpData = reinterpret_cast<LPSTR>(pcm_.data());
  header_.dwBufferLength = kCaptureBytes;
  status = waveInPrepareHeader(input_, &header_, sizeof(header_));
  if (status == MMSYSERR_NOERROR) {
    status = waveInAddBuffer(input_, &header_, sizeof(header_));
  }
  if (status == MMSYSERR_NOERROR) status = waveInStart(input_);
  if (status != MMSYSERR_NOERROR) Stop();
  return status;
}

DWORD WavRecorder::Stop() {
  if (!input_) return 0;
  waveInReset(input_);
  const DWORD bytes = std::min(header_.dwBytesRecorded, kCaptureBytes) & ~1UL;
  if (header_.dwFlags & WHDR_PREPARED) {
    waveInUnprepareHeader(input_, &header_, sizeof(header_));
  }
  waveInClose(input_);
  input_ = nullptr;
  return bytes;
}
