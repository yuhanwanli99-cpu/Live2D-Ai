#include "flutter_window.h"

#include <optional>
#include <string_view>

#include <flutter/standard_method_codec.h>

#include "flutter/generated_plugin_registrant.h"

FlutterWindow::FlutterWindow(const flutter::DartProject& project)
    : project_(project) {}

FlutterWindow::~FlutterWindow() {}

bool FlutterWindow::OnCreate() {
  if (!Win32Window::OnCreate()) {
    return false;
  }

  RECT frame = GetClientArea();

  // The size here must match the window dimensions to avoid unnecessary surface
  // creation / destruction in the startup path.
  flutter_controller_ = std::make_unique<flutter::FlutterViewController>(
      frame.right - frame.left, frame.bottom - frame.top, project_);
  // Ensure that basic setup of the controller was successful.
  if (!flutter_controller_->engine() || !flutter_controller_->view()) {
    return false;
  }
  RegisterPlugins(flutter_controller_->engine());
  wav_recorder_ = std::make_unique<WavRecorder>(flutter_controller_->engine()->messenger());
  window_channel_ = std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
      flutter_controller_->engine()->messenger(), "live2d_ai/window",
      &flutter::StandardMethodCodec::GetInstance());
  window_channel_->SetMethodCallHandler([](const auto& call, auto result) {
    if (call.method_name() != "revealDeskPet" || !call.arguments()) {
      result->NotImplemented();
      return;
    }
    const auto* pid = std::get_if<int32_t>(call.arguments());
    if (!pid || *pid <= 0) {
      result->Error("bad_pid", "Missing desk pet process ID");
      return;
    }
    struct WindowSearch { DWORD pid; HWND found; } search{static_cast<DWORD>(*pid), nullptr};
    EnumWindows([](HWND hwnd, LPARAM data) -> BOOL {
      auto& search = *reinterpret_cast<WindowSearch*>(data);
      DWORD owner = 0;
      GetWindowThreadProcessId(hwnd, &owner);
      if (owner != search.pid) return TRUE;
      wchar_t name[64]{};
      if (!GetClassNameW(hwnd, name, _countof(name)) ||
          std::wstring_view(name) != L"live2d-ai-desk-pet") return TRUE;
      search.found = hwnd;
      return FALSE;
    }, reinterpret_cast<LPARAM>(&search));
    DWORD_PTR reply = 0;
    const bool visible = search.found &&
        SendMessageTimeoutW(search.found, WM_APP + 43, 0, 0,
                            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT, 750, &reply) &&
        reply == 1 && IsWindowVisible(search.found) && !IsIconic(search.found);
    const bool focused = visible && SetForegroundWindow(search.found) != FALSE;
    result->Success(flutter::EncodableValue(flutter::EncodableMap{
        {flutter::EncodableValue("visible"), flutter::EncodableValue(visible)},
        {flutter::EncodableValue("focused"), flutter::EncodableValue(focused)},
    }));
  });
  stage_texture_ = std::make_unique<StageTexture>(flutter_controller_->engine());
  SetChildContent(flutter_controller_->view()->GetNativeWindow());
  file_drop_target_ = std::make_unique<FileDropTarget>(
      flutter_controller_->view()->GetNativeWindow(),
      flutter_controller_->engine()->messenger());

  flutter_controller_->engine()->SetNextFrameCallback([&]() {
    this->Show();
  });

  // Flutter can complete the first frame before the "show window" callback is
  // registered. The following call ensures a frame is pending to ensure the
  // window is shown. It is a no-op if the first frame hasn't completed yet.
  flutter_controller_->ForceRedraw();

  return true;
}

void FlutterWindow::OnDestroy() {
  if (window_channel_) window_channel_->SetMethodCallHandler(nullptr);
  window_channel_.reset();
  wav_recorder_.reset();
  file_drop_target_.reset();
  stage_texture_.reset();
  if (flutter_controller_) {
    flutter_controller_ = nullptr;
  }

  Win32Window::OnDestroy();
}

LRESULT
FlutterWindow::MessageHandler(HWND hwnd, UINT const message,
                              WPARAM const wparam,
                              LPARAM const lparam) noexcept {
  // Give Flutter, including plugins, an opportunity to handle window messages.
  if (flutter_controller_) {
    std::optional<LRESULT> result =
        flutter_controller_->HandleTopLevelWindowProc(hwnd, message, wparam,
                                                      lparam);
    if (result) {
      return *result;
    }
  }

  switch (message) {
    case WM_FONTCHANGE:
      flutter_controller_->engine()->ReloadSystemFonts();
      break;
  }

  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}
