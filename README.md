# Live2D-Ai

**0.8.0-rc.7 收口候选（未发布）** — a minimal, general-purpose **Live2D avatar ↔ AI dialogue** platform for **Windows 11 x64**.

The shipped product is the **native Windows launcher + session windows + windowless host**;
text → LLM (chat only) → TTS → lip-sync → Live2D render all run on the local host:

**text → LLM (chat only) → TTS → lip-sync → native Live2D windows**

This build is **unsigned** — SmartScreen may warn; verify the download against
`SHA256SUMS.txt` (see [packaging/windows/README.txt](packaging/windows/README.txt)).
Web (`--web`, `/app/`) is **no longer a release form** since 0.8; its routes are kept only
for the transition (see [docs/versions/0.8.md](docs/versions/0.8.md)).


The base installer and ZIP ship without models. The source tree contains the **bai** development fixture; the terms in [`assets/models/bai/MODEL_LICENSE.md`](assets/models/bai/MODEL_LICENSE.md) apply and are **not** an author authorization to redistribute. Import any other Live2D assets yourself, lawfully; models you import stay in your local model library and are **not** written into the repo. Complex extras (external input, persona, voice input, session memory, …) are optional Mods: each lives in its own local repo and is **not** compiled into the default build — the core loop runs without any Mod.

> Chinese: [README.zh-CN.md](./README.zh-CN.md)

---

## Features

### Core loop
- **LLM chat only** — OpenAI-compatible `/chat/completions` (SSE). No tools / function calling in the request body (regression-tested).
- **TTS as core** — OpenAI-compatible `/audio/speech`; endpoint comes from `[tts]` in `live2d-ai.toml`.
- **Sentence units** — split on real sentence boundaries; lip-sync driven by per-sentence audio + volume envelope.
- **Pure reducer core** (`live2d-ai-core`) — epoch gates + latches, no I/O, no async.
- **Supervisor** — dedicated thread + event loop for turns.

### Live2D + UI
- **Renderer** — [Ayagami](https://github.com/AyagamiDev/ayagami) (MIT OR Apache-2.0) + wgpu; **no** Live2D Cubism proprietary SDK in the Rust baseline.
- **Native windows** — Flutter Desktop launcher + session windows; the host runs windowless
  and streams render/state over the local WS (see [docs/versions/0.8.md](docs/versions/0.8.md)).
- **Model library** — extract the model and select its Cubism 3 `.model3.json` file in the native session. Switch and deactivate models in the same window, adjust the stage, and manage conversations stored locally.
- **Desktop pet** — an optional process Mod. Install a trusted, separately obtained package from the launcher's Function Packages screen.

### Mods
- Trait registry (`live2d-ai-mod-system`) stays in the core: enable / disable / restart at runtime.
- **The default build compiles 0 Mod factories** (`AVAILABLE_MOD_FACTORIES` is empty;
  `default_mods_manifest` has an empty `mods` object), so no Mod — not even
  `external-input` or `local-tts-melo` — is enabled out of the box.
- Nine factories exist (the 0.7.0 package links six; `persona` / `voice-input` / `memory` are legacy),
  each in its **own public repo** (not cloned with the core,
  not referenced by the core's Cargo manifests). Addresses are in
  [`docs/architecture/CURRENT.md`](docs/architecture/CURRENT.md) §8:

  | Repo (this machine) | crate | id |
  | --- | --- | --- |
  | `/home/skystar/live2d-ai-mod-external-input` | `live2d-ai-mod-external-input` | `external-input` |
  | `/home/skystar/live2d-ai-mod-persona` | `live2d-ai-mod-persona` | `persona`（legacy，0.7.0 起不随包） |
  | `/home/skystar/live2d-ai-mod-voice-input` | `live2d-ai-mod-voice-input` | `voice-input`（legacy，0.7.0 起不随包） |
  | `/home/skystar/live2d-ai-mod-memory` | `live2d-ai-mod-memory` | `memory`（legacy，0.7.0 起不随包） |
  | `/home/skystar/live2d-ai-mod-local-tts` | `live2d-ai-mod-local-tts` | `local-tts-melo` (`MELO_FACTORY`) |
  | `/home/skystar/live2d-ai-mod-local-engine` | `live2d-ai-mod-local-engine` | `local-engine` |
  | `/home/skystar/live2d-ai-mod-a2a` | `live2d-ai-mod-a2a` | `a2a` |
  | `/home/skystar/live2d-ai-mod-cosyvoice3` | `live2d-ai-mod-cosyvoice3` | `cosyvoice3-tts` (`COSYVOICE3_FACTORY`) |
  | `/home/skystar/live2d-ai-mod-desk-pet` | `live2d-ai-mod-desk-pet` | `desk-pet` |

- **Mounting is manual**: add the crate's `path` dependency back to the root
  `[workspace.dependencies]` and `live2d-ai-desktop`, re-add the factory to
  `AVAILABLE_MOD_FACTORIES` (plus count / id assertions) and restore that Mod's host
  routes / integration. There is **no dynamic loader**; none of this is in the default
  commit. See [`docs/architecture/two-repo-mods.md`](docs/architecture/two-repo-mods.md).
- While a Mod is unmounted its routes answer **404** with
  `error.code = "mod_disabled"`, without calling the LLM or `say`:
  `POST /api/v1/external/chat`, `POST /api/v1/voice/transcript`,
  `GET /.well-known/agent-card.json`, `POST /api/v1/a2a`.
- `local-engine` (0.3.4) is **spawn-only**: it starts a process and never writes
  `[tts]` / `[llm]`, probes, or swaps endpoints.
- `local-tts-melo` only launches the external Melo process (its `melo/` lives in the
  local-tts repo); it never writes `[tts]`. The sealed CosyVoice3 engine (`engine/`)
  also lives there and must **not** be re-registered until it is adapted.
- **`director` is not a Mod any more**: the rule table lives in the core, the director
  crate exited `AVAILABLE_MOD_FACTORIES`, no longer delivers cues, and must **not** be
  re-registered. The per-sentence second director path is a core resident: always on, no
  enable switch. Current contract: `docs/architecture/CURRENT.md` §4.
- Voice input: a local ASR **sidecar** (any process you run) POSTs transcripts to the
  (mounted) `POST /api/v1/voice/transcript`; no ASR runtime is linked into the binary.
- Mod failure disables that Mod only; the core loop keeps running.
- `wallpaper` / `pet-desktop` / `local-llm` are **ARCHIVED / deleted** and must **not**
  be re-registered; see [`docs/architecture/ARCHIVED-mods.md`](docs/architecture/ARCHIVED-mods.md).
  The user-facing stage/shell background (`DisplayPrefs`) is **kept** — it is not the
  wallpaper Mod.
- Contract, "add a Mod" checklist and the stable-release (Rust/C) rule:
  [`docs/architecture/mod-product-chain.md`](docs/architecture/mod-product-chain.md).

### Platform and support scope
- **Supported release form: Windows 11 x64** (native launcher + windowless host).
- Windows 10, ARM64 and 32-bit are **not** supported by this release line.
- Development/build host is WSL2 (Rust) plus a Windows machine for the Flutter Windows launcher.
- The package is **unsigned**; this is disclosed, not a promise to remove SmartScreen.

---

## Quick start

### Use the Windows package (supported form)

The release form is a **native Windows 11 x64 package** built by `scripts/pack-native-windows.ps1`
(portable ZIP plus an optional `setup.exe`). Verify `SHA256SUMS.txt`, then unzip and run
`live2d-ai-launcher.exe`; the launcher starts the windowless host. It is **unsigned**, so
SmartScreen may warn; the package contains **no Live2D model**, import your own via
设置 → 模型库. See [packaging/windows/README.txt](packaging/windows/README.txt) and the
[Win11 x64 acceptance checklist](packaging/windows/ACCEPTANCE-WIN11-x64.md).

### Build from source

Prerequisites: Rust **1.98.1** with the `x86_64-pc-windows-gnu` target for the host, Flutter **3.50.1**
(Windows desktop) for the launcher, Python 3 for the packer, and 7-Zip if you build `setup.exe`.

```bash
# 1) host (from WSL2; use the WSL mingw linker)
cargo build -p live2d-ai-desktop --release --target x86_64-pc-windows-gnu
# 2) launcher (from Windows; entry must be launcher_main.dart)
cd shell/flutter && flutter pub get && flutter build windows --release -t lib/launcher_main.dart
# 3) package (add -BuildSetup for setup.exe)
pwsh scripts/pack-native-windows.ps1 -Version 0.8.0-rc.7 -Variant noskin \
  -HostExe target/x86_64-pc-windows-gnu/release/live2d-ai-desktop.exe \
  -LauncherDir shell/flutter/build/windows/x64/runner/Release \
  -OutDir build/native/out -RustcVersion 1.98.1 -FlutterVersion 3.50.1 \
  -SourceHost <sha> -SourceLauncher <sha> -Python py -BuildSetup
```

The Web build (`--web`, `/app/`, `scripts/ignite.sh`) is **no longer a release form** since 0.8:
its routes are kept only for the transition; do not use it for acceptance. See
[docs/versions/0.8.md](docs/versions/0.8.md).

### Host CLI (developer / tooling)

The windowless host still accepts a few developer flags; `--web` remains available for the
**transition** Web path only (not a release form):

```bash
--web [--http-port P]   # transition only: serve the legacy /app/ Web UI
```

The native second shell is **gone** (removed from the build on 2026-10-01, D1/W2-B):
`--chat` / `--window-smoke` / `--model-smoke` / `--pet-mode` / `--benchmark*` no longer
exist. What remains besides `--web` is the audio smoke:

```bash
--audio-smoke [--audio-smoke-secs S] [--audio-smoke-silence]   # Audio smoke (tool)
```

Recovery (files + the 111 exiting tests, by name) and the full ledger live in
[docs/architecture/ARCHIVED-native-shell.md](./docs/architecture/ARCHIVED-native-shell.md);
the dormancy ledger is in [AGENTS.md](./AGENTS.md).

### Tests
```bash
cargo test --workspace --all-targets
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

---

## Architecture (crates)

```
crates/
  l2d                      Live2D render (Ayagami + wgpu)
  live2d-ai-core           Pure reducer state machine
  live2d-ai-runtime        LLM / TTS / conversation / settings
  live2d-ai-desktop        Supervisor + Web API + desktop shell
  l2d-wasm-demo            Web WASM render
  live2d-ai-mod-system     Mod traits / registry
  live2d-ai-mod-*          director (retired) / template; Mod implementations live in their own repos
```

Docs index: [docs/README.md](./docs/README.md) · Windows package: [packaging/windows](packaging/windows/README.txt) · Acceptance: [Win11 x64 checklist](packaging/windows/ACCEPTANCE-WIN11-x64.md)

---

## License & assets

- **Project code:** [AGPL-3.0-only](LICENSE) © 2026 Sakura Motion Project — the **only**
  public license for project-owned code. Commercial use is allowed as long as the AGPL
  terms are met; no extra license is needed.
- **Avoiding the AGPL source obligations?** That is **not** a second public license: it
  requires commercial payment plus a **separate written agreement**. Contact QQ
  `338438383` — see [COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md).
- **Third-party:** see [NOTICE](NOTICE) and [CREDITS.md](CREDITS.md)
- **Live2D models / textures:** not covered by AGPL; obtain and import lawfully. The **white model's few required files are tracked** (`bai.moc3`, `texture_00_4096.png`); the terms in [`assets/models/bai/MODEL_LICENSE.md`](assets/models/bai/MODEL_LICENSE.md) apply and are **not** an author authorization to redistribute. Imported models stay in your local model library and are not written into the repo. Scope notes: [LICENSE-SCOPE.md](LICENSE-SCOPE.md)

Render stack uses open-source Ayagami — not Live2D Inc.’s proprietary Cubism Core SDK. If you add third-party Cubism binaries yourself, those stay under Live2D’s own EULA and are never part of this project’s license.
