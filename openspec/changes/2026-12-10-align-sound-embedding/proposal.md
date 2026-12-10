## Why

主线 `bgm-tauri2@75e49b6` 为以声搜声加入 CLAP 声纹与旋律（chroma）对齐：同一录音仍按指纹匹配，翻唱与不同音色先由声纹召回、再用旋律对齐排序。GPUI 侧只有自研的纯 Rust 指纹引擎，跨版本检索不可用。

## What Changes

- 引入 ONNX Runtime 动态加载与 CLAP HTSAT 量化模型，按主线常量校验模型大小与 SHA-256。
- 索引条目新增声纹向量、窗口偏移与旋律指纹，复用 `bgm_core::audio_embedding` 与 `bgm_core::chroma`。
- 以声搜声改为指纹与声纹两路检索并合并结果，标注「同一录音」与「相似版本」，一路失败只产生告警。
- 新增声纹生成、进度、取消与状态查询，超出自动上限时需用户确认。
- 随包分发 macOS arm64 的 ONNX Runtime 与许可证材料。

## Capabilities

### Modified Capabilities

- `audio-index`

## Impact

涉及 `src/audio_index.rs`、`src/view/audio_tools.rs`、`scripts/package-macos.sh` 与根 `Cargo.toml`。前置为 `2026-12-10-align-edge-tts` 中完成的 `core/` 同步。新增 `ort =2.0.0-rc.15`（load-dynamic）依赖，仓库与安装包体积增加约 55 MB，MSRV 提升到 1.92。
