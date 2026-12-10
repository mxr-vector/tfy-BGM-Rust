## Context

前置变更为 `2026-12-10-align-edge-tts` 中完成的 `core/` 同步（`bgm-tauri2@87599da`）。GPUI 的 `src/audio_index.rs` 是自研纯 Rust 指纹引擎（11 025 Hz、17 段子带能量差分），不使用 `bgm_core::audio_index`；主线 `resources/ort/` 只带 Windows 与 Linux 运行库，没有 macOS 版本。

## Decisions

保留现有指纹引擎与索引文件格式，追加声纹与旋律字段；不引入主线的 ffmpeg / Chromaprint 分析链。旋律指纹与声纹窗口复用现有 rodio 解码：chroma 用 11 025 Hz，CLAP 用 48 kHz 单声道。

ONNX Runtime 采用 `ort` 的 load-dynamic：按 `ORT_DYLIB_PATH`、可执行文件同级 `ort/{arch}/libonnxruntime.dylib`、应用资源目录的顺序查找，并校验 Mach-O 架构。运行库取官方 `onnxruntime-osx-arm64` 发布包，许可证与第三方声明随包。

检索沿用主线融合策略：指纹命中标为「同一录音」；声纹召回前 24 条后用 chroma 在 12 个移调 × 5 个速度比例下对齐重排，标为「相似版本」。两路独立，一路不可用只写入告警。

声纹按曲目 4 个窗口、查询 1–3 个窗口生成；自动生成上限 50 首，超出需确认；生成可取消，取消后保留已完成条目。

MSRV 随 `ort` 提升到 1.92，同步更新 `Cargo.toml` 与 `AGENTS.md`。

## Risks

模型与运行库体积、签名与公证；`ort` 为 rc 版本；整库声纹推理耗时较长，需要分批落盘与取消；索引体积按每首约 12 KB 增长。
