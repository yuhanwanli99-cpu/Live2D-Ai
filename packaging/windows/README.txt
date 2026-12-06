Live2D-Ai 0.8.0-rc.5 Windows 原生包（不含皮套）

适用：Windows 11 x64。本包没有代码签名；首次运行若出现「Windows 已保护你的电脑」，
选择「更多信息」→「仍要运行」。请用发布页的 SHA-256 核对下载文件。

怎么用
1. 解压 zip（或运行安装程序）后，双击 live2d-ai-launcher.exe。不要只双击 zip。
2. 启动器点「启动」，等宿主就绪，再点「打开会话」。
3. 设置 → 模型服务 → 填写你自己的 DeepSeek API Key；对话与云端语音共用这把 Key。
4. 本包不含任何角色模型：舞台上没有角色是正常的。把合法取得的模型放到
   assets\models\<名字>\，再到 设置 → 模型库 导入并激活；激活后原生舞台会自动加载。
5. 本包（noskin）不含任何功能包，也没有 mods-packages\ 目录——找不到桌宠不是缺陷。
   需要桌宠等外置功能包时另行取得，在启动器里「安装功能包」装入；它同样不含角色文件。

包里有什么
- live2d-ai-launcher.exe  日常入口（原生窗口，不打开浏览器）
- live2d-ai-desktop.exe   无窗宿主，由启动器拉起
- data\  Flutter 资源；flutter_windows.dll 与 VC++ 运行库已放在旁边
- assets\actions\  动作预设（程序数据，不是皮套）
- assets\models\   空的模型目录，只留导入说明
- live2d-ai.toml    出厂配置；语音走 DeepSeek 云端，不依赖本机语音模型
- pack-manifest.json  本包身份（源码/工具链/协议/逐文件 SHA-256）
- 包外 SHA256SUMS.txt 记录便携 ZIP 与安装程序的哈希，下载后请自行核对

不在包里：任何 Live2D 模型/贴图/语音权重/API Key/本机配置/聊天记录。
支持范围：Windows 11 x64（本期实测口径）；Windows 10 与 ARM64 本期不承诺。
Web UI：0.8 起不再是产品入口；本包不含 Web/WASM 产物。
