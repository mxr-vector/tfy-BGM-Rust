## Why

主线 `bgm-tauri2@87599da` 已用 Microsoft Edge 在线朗读替换 Kokoro 语音引擎：`src-tauri`、`core` 与 `ui` 中不再有 Kokoro 的模型、音色或下载源，共享核心的 `TTS_SHERPA_MODEL_IDS` 只剩 ZipVoice 两个 id，并新增 `TTS_EDGE_MODEL_ID`。GPUI 侧仍以 Kokoro 为默认本地引擎，模型目录、偏好契约和界面文案都会与主线脱节。

## What Changes

- 将 `core/` 整目录同步到 `bgm-tauri2@87599da`，保留 GPUI 的两处 macOS 测试守卫。
- 移除 GPUI 的 Kokoro 模型、103 位说话人目录、下载源与界面面板。
- 接入 Edge 在线朗读：在线音色列表与缓存、离线兜底清单、音色名校验、24 kHz MP3 纯 Rust 解码，并复用既有轨道拼装流程。
- 合成请求由说话人序号改为音色名，本地引擎只保留 ZipVoice 与 CosyVoice3。
- 新增参考音频文件导入（5–15 秒、25 MB、16 kHz 单声道），导入后要求补全逐字稿。
- 修正录音提示文案错别字。

## Capabilities

### Modified Capabilities

- `text-to-speech`
- `music-workspace`

## Impact

涉及 `core/`、`src/library/tts/`、`src/view/speech_tools.rs`、`src/library.rs` 与根 `Cargo.toml`。新增 `edge-tts-rust`、`symphonia-core`、`symphonia-bundle-mp3`、`rustls` 与 `tokio-util` 依赖。合成文本会发送到 Microsoft 在线服务，界面需明示；离线时音色列表退回内置清单，合成直接报错。
