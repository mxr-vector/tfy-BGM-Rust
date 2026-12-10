## 1. 共享核心与依赖

- [x] 1.1 将 `core/` 整目录同步到 `bgm-tauri2@87599da`，重套两处 macOS 测试守卫并确认非测试代码逐字节一致
- [x] 1.2 适配 GPUI 侧对 `TTS_SHERPA_MODEL_IDS`、prefs 新字段与模型清单的引用
- [x] 1.3 引入 Edge 依赖并确认工作区可构建

## 2. Edge 在线朗读

- [x] 2.1 实现 `src/library/tts/edge.rs`：音色列表与缓存、兜底清单、音色校验、语速换算、MP3 解码与错误文案
- [x] 2.2 将 Edge 接入 `Session` 进程内后端，合成请求改为音色名并保留取消语义
- [x] 2.3 移除 Kokoro 模型、说话人目录、下载源与界面面板
- [x] 2.4 实现参考音频文件导入与逐字稿补全
- [x] 2.5 更新文生语音页的引擎页签、在线状态、提示与录音文案

## 3. 验证

- [x] 3.1 运行 `cargo check --workspace --all-targets`、`cargo fmt --all -- --check` 与 `cargo test --workspace`
- [ ] 3.2 联网实测在线音色列表与一次真实合成，核对 24 kHz 输出、试听与另存
- [ ] 3.3 验证取消、离线兜底音色、参考音频导入，以及 Kokoro 移除后的 ZipVoice 与 CosyVoice3 路径
- [x] 3.4 运行 `openspec validate 2026-12-10-align-edge-tts --strict`

`core/` 已整目录同步到 `bgm-tauri2@87599da`，非测试代码与主线逐字节一致；`#[cfg(test)]` 下保留三处 macOS 守卫（chromaprint 缺失、APFS 大小写不敏感、缺少 `bgm/` 测试音频）。共享偏好字段数随 `subtitle_separation_enabled` 由 37 变为 38。

软件验证覆盖语速换算、音色名校验、MP3 解码拒绝、离线兜底清单、在线引擎无需模型文件与下载源，以及参考音频导入的 16 kHz 归一化、时长与体积上限和不可解码文件。联网验收（`--ignored`）实测在线音色列表、引擎合成、完整会话路径输出 24 kHz 归一化 WAV，以及未选音色时的报错。

原生窗口验收待补：在线音色面板的筛选与选择、试听与另存、取消合成、导入音频后的逐字稿流程，以及 Kokoro 移除后的 ZipVoice 与 CosyVoice3 实机路径。
