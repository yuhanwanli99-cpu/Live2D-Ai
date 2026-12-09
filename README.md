# Live2D-Ai

> **A native Windows Live2D + AI performance application built with a Minecraft-style Mod architecture.**
> Out of the box, the core app drives any standard humanoid Live2D avatar with AI dialogue, voice synthesis, lip-sync, and expressive motion — while keeping advanced features (desktop pet, long-term memory, local TTS, external integrations, etc.) as independent Mods in separate repositories.

[中文文档 (README.zh-CN.md)](./README.zh-CN.md)

---

## Why Live2D-Ai?

Most AI avatar projects tangle rendering, memory, desktop-pet windows, voice engines, and third-party integrations into one fragile monolith. **Live2D-Ai separates the core stage from optional Mods — just like Minecraft:**

- **Core App (this repo):** Lightweight, self-contained, and ready to use on its own. Open it, drop in a Live2D model, configure an OpenAI-compatible LLM / TTS / ASR key, and start talking.
- **Mod Ecosystem (separate repos):** Features like Desktop Pet, Long-Term Memory, External Input, CosyVoice3, and A2A live in their own repositories and connect to the host via a versioned local protocol (`live2d-ai-mod-protocol`). Both the core repo and every Mod repo stay clean and easy to maintain.

```text
User Input (Text / Mic ASR)
   │
   ▼
LLM (OpenAI-compatible chat) ──► Immediate streaming text in chat UI
   │
   ▼
Director (Per-sentence emotion & motion cues)
   │
   ▼
TTS (OpenAI-compatible / DeepSeek / local TTS) ──► Real-time audio + Lip-sync
   │
   ▼
Live2D Renderer (Ayagami + wgpu) ──► Shared-Memory Native Texture (up to 240 FPS)
   │
   ▼
Windows Native App (Flutter Desktop) ◄──► Optional Out-of-Process Mods (Protocol v2)
```

---

## Highlights

### Native Windows 11 Experience
- **High-DPI & High Refresh Rate:** Dynamic resolution scaling up to 1080p/2K with `wgpu` async readback → triple-buffered shared memory → Flutter Windows `PixelBufferTexture`, supporting **60 / 120 / 144 / 240 FPS** hot-switching.
- **Smooth Stage Controls:** Full-stage camera zoom (up to 300%) and free drag handled directly by the host renderer — no invisible clipping box, transparent alpha blending over custom backgrounds.
- **Drag & Drop Everything:**
  - Drag a `.model3.json` file or an **entire model folder** directly into the window to import and hot-swap avatars (with multi-model picker if a folder contains several models).
  - Drag `.png` / `.jpg` / `.jpeg` / `.webp` images onto the stage or theme panel to apply and persist custom backgrounds immediately.
- **Built-in Voice Input (ASR):** Native Windows microphone recording (`waveIn`, 16-bit mono PCM WAV) routed to DeepSeek `/v1/tools/asr`, filling recognized text directly into the input box.
- **Clear Feedback & Resilience:** Streaming text displays immediately without waiting on TTS; API key changes hot-reload without restarting; auth/network/TTS errors show clear actionable messages directly in chat.

### Universal Avatar & Clean Core
- **No Proprietary Cubism SDK Required:** Built on open-source [Ayagami](https://github.com/AyagamiDev/ayagami) (MIT / Apache-2.0) + `wgpu`.
- **Avatar-Agnostic:** Works with any lawfully obtained standard Live2D `.model3.json` model. Ships a minimal white reference model (`bai`) for development; user-imported models stay in your local library.
- **Zero Bundled Mod Bloat:** The core binary compiles with zero hardcoded Mod implementations; UI entries like "Switch to Desktop Pet" appear dynamically only when the corresponding Mod is installed and enabled.

---

## Mod Ecosystem

Each Mod lives in its own repository and connects to the host over the local Mod protocol:

| Mod | Repository | Role |
|---|---|---|
| **Desk Pet** | [live2d-ai-mod-desk-pet](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-desk-pet) | Transparent always-on-top desktop pet window (click-through, bubble, OBS capture) |
| **Memory** | [live2d-ai-mod-memory](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-memory) | Local long-term conversation memory |
| **CosyVoice3 TTS** | [live2d-ai-mod-cosyvoice3](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-cosyvoice3) | Local CosyVoice3 voice synthesis bridge |
| **Local TTS (Melo)** | [live2d-ai-mod-local-tts](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-local-tts) | Local MeloTTS process launcher |
| **Local Engine** | [live2d-ai-mod-local-engine](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-local-engine) | Spawn-only local inference engine manager |
| **External Input** | [live2d-ai-mod-external-input](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-external-input) | External event / danmaku / API message injection |
| **A2A** | [live2d-ai-mod-a2a](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-a2a) | Agent-to-Agent protocol bridge |
| **Persona** *(legacy)* | [live2d-ai-mod-persona](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-persona) | Legacy character card Mod |
| **Voice Input** *(legacy)* | [live2d-ai-mod-voice-input](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-voice-input) | Legacy ASR sidecar Mod (core now has built-in ASR) |

---

## Quick Start (Windows 11 x64)

### Option 1: Portable Release Package
1. Download and unzip the Windows portable release ZIP (verify `SHA256SUMS.txt`).
2. Double-click `live2d-ai-launcher.exe` (unsigned build — SmartScreen may prompt).
3. Drag your Live2D model folder into the window, open **Settings → Model Service / Keys** to configure your API key, and start chatting.

### Option 2: Build from Source (Pure Windows — No WSL2 Required)

**Prerequisites:**
- Windows 11 x64 + Visual Studio 2022 C++ Build Tools
- Rust toolchain (`x86_64-pc-windows-gnu` or `msvc`)
- Flutter Desktop for Windows (`3.50+`)

```powershell
# 1. Build the Rust local host
cargo build -p live2d-ai-desktop --release

# 2. Build the Flutter Windows native app
Push-Location shell\flutter
flutter pub get
flutter build windows --release -t lib/launcher_main.dart
Pop-Location

# 3. Package into a portable Windows ZIP (optional)
.\scripts\pack-native-windows.ps1 `
  -Version 0.8.0-rc.8 `
  -HostExe target\release\live2d-ai-desktop.exe `
  -LauncherDir shell\flutter\build\windows\x64\runner\Release
```

---

## Repository Layout

```text
crates/
  live2d-ai-core           Pure state machine & core domain logic (no I/O)
  live2d-ai-runtime        LLM, TTS, ASR, conversation engine, and director
  live2d-ai-desktop        Windowless local host (HTTP/WS API, audio, shared-memory render)
  l2d                      Live2D model loader & wgpu offscreen renderer (Ayagami)
  l2d-preset               Expression & gesture motion preset runtime
  live2d-ai-mod-system     Mod trait & lifecycle registry
  live2d-ai-mod-protocol   Versioned host <-> out-of-process Mod protocol (v2)
  live2d-ai-mod-template   Starter template for building new Mods
shell/flutter/             Windows native Flutter desktop UI + Win32 texture/drop/audio bridge
packaging/windows/         Windows installer, manifest, and packaging scripts
```

---

## License & Assets

- **Project Code:** [AGPL-3.0-only](LICENSE) © 2026 Sakura Motion Project. Commercial use is permitted under AGPL-3.0 terms. For commercial licensing without AGPL source-sharing obligations, a separate written agreement is required — see [COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md) (Contact QQ: `338438383`).
- **Third-Party Notices:** See [NOTICE](NOTICE) and [CREDITS.md](CREDITS.md).
- **Live2D Models & Textures:** Not covered by AGPL. Obtain and import your own models lawfully. The reference white model (`assets/models/bai`) is subject to [`assets/models/bai/MODEL_LICENSE.md`](assets/models/bai/MODEL_LICENSE.md) and is not authorized for redistribution. See [LICENSE-SCOPE.md](LICENSE-SCOPE.md).
- **Renderer:** Uses open-source Ayagami rather than Live2D Inc.'s proprietary Cubism Core SDK.
