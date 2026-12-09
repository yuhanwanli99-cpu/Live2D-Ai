#include "stage_texture.h"

#include <flutter/method_channel.h>
#include <flutter/plugin_registrar_windows.h>
#include <flutter/standard_method_codec.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <deque>
#include <mutex>
#include <thread>
#include <vector>

namespace {

using Clock = std::chrono::steady_clock;
using flutter::EncodableMap;
using flutter::EncodableValue;
using namespace std::chrono_literals;

constexpr uint32_t kCapacity = 1920 * 1080 * 4;
constexpr uint32_t kSlotCount = 3;
constexpr uint32_t kMapSize = 256 + kSlotCount * kCapacity;

// Layout shared with the Rust host. Both processes use atomic operations on
// control words. Slot metadata and pixels are read only while the slot is held.
struct alignas(64) Header {
  LONG magic;
  LONG version;
  volatile LONG latest;
  LONG capacity;
  volatile LONG fps_x100;
  volatile LONG dropped;
  LONG reserved[10];
};

struct alignas(64) Slot {
  volatile LONG state;
  volatile LONG sequence;
  LONG width;
  LONG height;
  LONG model_generation;
  LONG viewport_generation;
  LONG readback_us;
  LONG copy_us;
  LONG reserved[8];
};

static_assert(sizeof(Header) == 64 && sizeof(Slot) == 64);

uint32_t Load(volatile LONG& word) {
  return static_cast<uint32_t>(InterlockedCompareExchange(&word, 0, 0));
}

class Surface {
 public:
  explicit Surface(const std::string& name) {
    const std::wstring wide_name(name.begin(), name.end());
    mapping_ = OpenFileMappingW(FILE_MAP_WRITE, FALSE, wide_name.c_str());
    if (mapping_) {
      bytes_ = static_cast<uint8_t*>(
          MapViewOfFile(mapping_, FILE_MAP_WRITE, 0, 0, kMapSize));
      frame_ready_ = OpenEventW(SYNCHRONIZE, FALSE, (wide_name + L".frame").c_str());
    }
  }

  ~Surface() {
    Stop();
    if (bytes_) UnmapViewOfFile(bytes_);
    if (frame_ready_) CloseHandle(frame_ready_);
    if (mapping_) CloseHandle(mapping_);
  }

  bool Start(flutter::TextureRegistrar* registrar) {
    if (!bytes_ || !frame_ready_ ||
        header()->magic != 0x5344324c || header()->version != 1 ||
        header()->capacity != static_cast<LONG>(kCapacity)) {
      return false;
    }
    id_ = registrar->RegisterTexture(&texture_);
    if (id_ < 0) return false;
    notifier_ = std::thread([this, registrar] {
      uint32_t previous = 0;
      bool has_previous = false;
      while (!stop_) {
        const auto index = Load(header()->latest);
        if (index < kSlotCount) {
          const auto sequence = Load(slot(index)->sequence);
          if (!has_previous || sequence != previous) {
            has_previous = true;
            previous = sequence;
            registrar->MarkTextureFrameAvailable(id_);
          }
        }
        WaitForSingleObject(frame_ready_, 32);
      }
    });
    return true;
  }

  int64_t id() const { return id_; }

  void Stop() {
    stop_ = true;
    if (notifier_.joinable()) notifier_.join();
  }

  EncodableMap Stats() {
    std::lock_guard<std::mutex> lock(metrics_lock_);
    const auto now = Clock::now();
    TrimSamples(now);
    std::vector<double> intervals;
    for (size_t index = 1; index < samples_.size(); ++index) {
      intervals.push_back(
          std::chrono::duration<double, std::milli>(
              samples_[index] - samples_[index - 1]).count());
    }
    std::sort(intervals.begin(), intervals.end());
    double fps = 0;
    if (samples_.size() > 1 && now - samples_.back() < 250ms) {
      fps = static_cast<double>(samples_.size() - 1) /
            std::chrono::duration<double>(
                samples_.back() - samples_.front()).count();
    }
    return {
        {EncodableValue("width"), EncodableValue(last_width_)},
        {EncodableValue("height"), EncodableValue(last_height_)},
        {EncodableValue("sequence"), EncodableValue(int64_t(last_sequence_))},
        {EncodableValue("modelGeneration"), EncodableValue(last_model_)},
        {EncodableValue("hostFps"), EncodableValue(Load(header()->fps_x100) / 100.0)},
        {EncodableValue("hostDropped"), EncodableValue(int64_t(Load(header()->dropped)))},
        {EncodableValue("textureFps"), EncodableValue(fps)},
        {EncodableValue("dropped"), EncodableValue(dropped_)},
        {EncodableValue("p95"), EncodableValue(
             intervals.empty() ? 0.0 : intervals[(intervals.size() * 95 - 1) / 100])},
        {EncodableValue("readbackUs"), EncodableValue(last_readback_us_)},
        {EncodableValue("copyUs"), EncodableValue(last_copy_us_)},
        {EncodableValue("uploadUs"), EncodableValue(upload_us_)},
    };
  }

 private:
  struct Frame {
    Surface* owner;
    Slot* slot;
    Clock::time_point acquired;
    FlutterDesktopPixelBuffer buffer;
  };

  Header* header() const { return reinterpret_cast<Header*>(bytes_); }
  Slot* slot(uint32_t index) const {
    return reinterpret_cast<Slot*>(bytes_ + 64 + index * 64);
  }

  const FlutterDesktopPixelBuffer* Acquire() {
    for (uint32_t attempt = 0; attempt < kSlotCount; ++attempt) {
      const auto index = Load(header()->latest);
      if (index >= kSlotCount) return nullptr;
      auto* locked = slot(index);
      if (InterlockedCompareExchange(&locked->state, 3, 2) != 2) continue;
      const auto width = static_cast<uint32_t>(locked->width);
      const auto height = static_cast<uint32_t>(locked->height);
      if (!width || !height || width > 1920 || height > 1920 ||
          width * height * 4 > kCapacity) {
        InterlockedExchange(&locked->state, 2);
        return nullptr;
      }
      auto& frame = frames_[index];
      frame = {this, locked, Clock::now(), {
          bytes_ + 256 + index * kCapacity, width, height,
          [](void* context) {
            auto& current = *static_cast<Frame*>(context);
            current.owner->Record(current);
            InterlockedExchange(&current.slot->state, 2);
          },
          &frame}};
      return &frame.buffer;
    }
    return nullptr;
  }

  void TrimSamples(Clock::time_point now) {
    while (!samples_.empty() && now - samples_.front() > 2s) {
      samples_.pop_front();
    }
  }

  void Record(const Frame& frame) {
    const auto now = Clock::now();
    const auto& current = *frame.slot;
    const auto sequence = static_cast<uint32_t>(current.sequence);
    std::lock_guard<std::mutex> lock(metrics_lock_);
    if (last_width_) {
      const uint32_t distance = sequence - last_sequence_;
      if (!distance || distance > 0x7fffffff) return;
      dropped_ += distance - 1;
    }
    last_sequence_ = sequence;
    last_width_ = current.width;
    last_height_ = current.height;
    last_model_ = current.model_generation;
    last_readback_us_ = current.readback_us;
    last_copy_us_ = current.copy_us;
    upload_us_ = std::chrono::duration<double, std::micro>(now - frame.acquired).count();
    samples_.push_back(now);
    TrimSamples(now);
  }

  HANDLE mapping_ = nullptr;
  HANDLE frame_ready_ = nullptr;
  uint8_t* bytes_ = nullptr;
  int64_t id_ = -1;
  std::atomic<bool> stop_{false};
  std::thread notifier_;
  std::array<Frame, kSlotCount> frames_{};
  flutter::TextureVariant texture_{flutter::PixelBufferTexture(
      [this](size_t, size_t) { return Acquire(); })};
  std::mutex metrics_lock_;
  std::deque<Clock::time_point> samples_;
  uint32_t last_sequence_ = 0;
  int32_t last_width_ = 0;
  int32_t last_height_ = 0;
  int32_t last_model_ = 0;
  int32_t last_readback_us_ = 0;
  int32_t last_copy_us_ = 0;
  double upload_us_ = 0;
  int64_t dropped_ = 0;
};

}  // namespace

class StageTexture::Impl {
 public:
  explicit Impl(flutter::FlutterEngine* engine)
      : registrar_(flutter::PluginRegistrarManager::GetInstance()
                       ->GetRegistrar<flutter::PluginRegistrarWindows>(
                           engine->GetRegistrarForPlugin("Live2DStageTexture"))
                       ->texture_registrar()),
        channel_(engine->messenger(), "live2d_ai/stage_texture",
                 &flutter::StandardMethodCodec::GetInstance()) {
    channel_.SetMethodCallHandler([this](const auto& call, auto result) {
      if (call.method_name() == "open") {
        const auto* name = std::get_if<std::string>(call.arguments());
        if (!name || name->rfind("Local\\Live2D", 0) != 0 ||
            name->size() > 128 || name->find_first_not_of(
                "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-.\\") !=
                std::string::npos) {
          result->Error("invalid_name", "Invalid stage mapping name");
          return;
        }
        auto incoming = std::make_shared<Surface>(*name);
        if (!incoming->Start(registrar_)) {
          result->Error("unavailable", "Could not open the stage mapping");
          return;
        }
        Close();
        surface_ = std::move(incoming);
        result->Success(EncodableValue(surface_->id()));
      } else if (call.method_name() == "stats") {
        result->Success(EncodableValue(surface_ ? surface_->Stats() : EncodableMap{}));
      } else if (call.method_name() == "close") {
        if (surface_ && call.arguments() &&
            call.arguments()->TryGetLongValue() == surface_->id()) {
          Close();
        }
        result->Success();
      } else {
        result->NotImplemented();
      }
    });
  }

  ~Impl() {
    channel_.SetMethodCallHandler(nullptr);
    Close();
  }

 private:
  void Close() {
    if (!surface_) return;
    auto retiring = std::move(surface_);
    retiring->Stop();
    registrar_->UnregisterTexture(retiring->id(), [retiring] {});
  }

  flutter::TextureRegistrar* registrar_;
  flutter::MethodChannel<EncodableValue> channel_;
  std::shared_ptr<Surface> surface_;
};

StageTexture::StageTexture(flutter::FlutterEngine* engine)
    : impl_(std::make_unique<Impl>(engine)) {}

StageTexture::~StageTexture() = default;
