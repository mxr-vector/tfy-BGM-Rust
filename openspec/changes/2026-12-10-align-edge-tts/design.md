## Context

GPUI 开发基线为 `83c520f`，共享核心对齐 `bgm-tauri2@0f2cc01`。本轮对齐 `bgm-tauri2@87599da`，区间共 23 个提交。

## Decisions

共享核心整目录复制到 `core/`，只保留 `audio_index.rs` 的 chromaprint 缺失守卫与 `library.rs` 的 macOS 大小写守卫；非测试代码与主线逐字节一致。

Edge 作为进程内后端接入 `Session`，与 CosyVoice3 同级，不走 `--tts-worker` 子进程。客户端在独立 tokio 运行时上阻塞执行，取消由 `Progress` 的取消标志桥接到 `CancellationToken`。

音色列表按主线规则缓存：成功结果 12 小时、兜底清单 10 分钟，网络失败时优先旧缓存，再退回内置常见音色。GPUI 沿用自身的临时文件与另存交付，不引入主线的应用缓存目录与 8 条 / 512 MB 裁剪。

rustls 进程级 CryptoProvider 在首次建连前显式安装，避免依赖树同时存在 ring 与 aws-lc-rs 时建连 panic。

合成请求的音色由 `speaker: i32` 改为 `voice: Option<String>`；ZipVoice 不使用音色序号，Ready 帧继续按原协议回传。

参考音频导入复用现有 ffmpeg 归一化路径，校验上限与主线一致（25 MB、5–15 秒、16 kHz 单声道），导入后逐字稿留空并要求用户补全。

## Risks

在线引擎依赖网络与第三方服务：离线时列表退回内置清单、合成直接报错；合成文本外发需在界面明示。

主线 `5b103d6` 与 `598e862` 的 CosyVoice3 改动针对其自身的实现缺陷（`uv venv --force` 被 uv 0.9.26 移除、拼接 `cpython-3.11.14-{os}-{arch}-{env}` 路径），GPUI 的环境准备不使用这两种写法，本轮不改 CosyVoice3 的托管 Python 发现与就绪判定。
