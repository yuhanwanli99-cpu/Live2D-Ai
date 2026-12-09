#include "file_drop_target.h"

#include <ole2.h>
#include <shellapi.h>

#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>

#include <string>

#include "utils.h"

namespace {

using flutter::EncodableList;
using flutter::EncodableMap;
using flutter::EncodableValue;

class DropTarget final : public IDropTarget {
 public:
  DropTarget(HWND window, flutter::BinaryMessenger* messenger)
      : window_(window),
        channel_(messenger, "live2d_ai/file_drop",
                 &flutter::StandardMethodCodec::GetInstance()) {}

  HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
    if (!out) return E_POINTER;
    *out = nullptr;
    if (iid != IID_IUnknown && iid != IID_IDropTarget) return E_NOINTERFACE;
    *out = static_cast<IDropTarget*>(this);
    AddRef();
    return S_OK;
  }

  ULONG STDMETHODCALLTYPE AddRef() override { return ++refs_; }

  ULONG STDMETHODCALLTYPE Release() override {
    const ULONG remaining = --refs_;
    if (!remaining) delete this;
    return remaining;
  }

  HRESULT STDMETHODCALLTYPE DragEnter(IDataObject* object, DWORD, POINTL point,
                                      DWORD* effect) override {
    paths_ = ReadPaths(object);
    SelectEffect(effect);
    Send("enter", point, paths_);
    return S_OK;
  }

  HRESULT STDMETHODCALLTYPE DragOver(DWORD, POINTL point,
                                     DWORD* effect) override {
    SelectEffect(effect);
    if (!paths_.empty()) Send("move", point, {});
    return S_OK;
  }

  HRESULT STDMETHODCALLTYPE DragLeave() override {
    paths_.clear();
    // OLE also calls DragLeave when Escape cancels the drag.
    Send("leave", {}, {});
    return S_OK;
  }

  HRESULT STDMETHODCALLTYPE Drop(IDataObject* object, DWORD, POINTL point,
                                 DWORD* effect) override {
    paths_ = ReadPaths(object);
    SelectEffect(effect);
    Send(*effect == DROPEFFECT_COPY ? "drop" : "leave", point, paths_);
    paths_.clear();
    return S_OK;
  }

 private:
  static EncodableList ReadPaths(IDataObject* object) {
    EncodableList paths;
    FORMATETC format{CF_HDROP, nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    STGMEDIUM medium{};
    if (!object || FAILED(object->GetData(&format, &medium))) return paths;
    const HDROP drop = static_cast<HDROP>(medium.hGlobal);
    // This window imports one item at a time. Preserve the actual count as
    // "more than one", without allocating one entry per file in a large drag.
    const UINT count = DragQueryFileW(drop, 0xffffffff, nullptr, 0);
    for (UINT index = 0; index < count && index < 2; ++index) {
      const UINT length = DragQueryFileW(drop, index, nullptr, 0);
      std::wstring path(length + 1, L'\0');
      if (!DragQueryFileW(drop, index, path.data(), length + 1)) continue;
      const DWORD attributes = GetFileAttributesW(path.c_str());
      paths.emplace_back(EncodableMap{
          {EncodableValue("path"), EncodableValue(Utf8FromUtf16(path.c_str()))},
          {EncodableValue("directory"),
           EncodableValue(attributes != INVALID_FILE_ATTRIBUTES &&
                          (attributes & FILE_ATTRIBUTE_DIRECTORY) != 0)},
      });
    }
    ReleaseStgMedium(&medium);
    return paths;
  }

  void SelectEffect(DWORD* effect) const {
    *effect = (*effect & DROPEFFECT_COPY) && !paths_.empty()
                  ? DROPEFFECT_COPY
                  : DROPEFFECT_NONE;
  }

  void Send(const char* method, POINTL screen, const EncodableList& paths) {
    POINT point{screen.x, screen.y};
    ScreenToClient(window_, &point);
    const UINT dpi = GetDpiForWindow(window_);
    const double scale = dpi ? 96.0 / dpi : 1.0;
    channel_.InvokeMethod(method, std::make_unique<EncodableValue>(
        EncodableMap{
            {EncodableValue("x"), EncodableValue(point.x * scale)},
            {EncodableValue("y"), EncodableValue(point.y * scale)},
            {EncodableValue("paths"), EncodableValue(paths)},
        }));
  }

  ULONG refs_ = 1;
  const HWND window_;
  flutter::MethodChannel<EncodableValue> channel_;
  EncodableList paths_;
};

}  // namespace

FileDropTarget::FileDropTarget(HWND window,
                               flutter::BinaryMessenger* messenger) {
  auto* target = new DropTarget(window, messenger);
  if (SUCCEEDED(RegisterDragDrop(window, target))) registered_window_ = window;
  target->Release();
}

FileDropTarget::~FileDropTarget() {
  if (registered_window_) RevokeDragDrop(registered_window_);
}
