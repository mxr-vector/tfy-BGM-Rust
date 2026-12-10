## Why

主线 `bgm-tauri2@425929e` 为字幕生成加入「人声分离」开关与口播素材快速导入：口播和语音类素材不必先分离即可识别，视频素材可提取首条音轨后进入曲库。GPUI 侧的生成链路把字幕与分离产物绑定，既无法跳过分离，也没有导入入口。

## What Changes

- 接入共享核心的 `subtitle_separation_enabled` 偏好，并在字幕页提供开关。
- 生成链路支持跳过分离：直接归一化并识别原始音频，写字幕前清理该曲目既有的分离交付目录，记录不再写分离字段。
- 新增口播素材导入：音频直接导入曲库，视频经 ffmpeg 提取首条音轨（AAC / M4A）后导入，导入结果自动加入字幕待生成记录。
- 本机 HTTP 生成接口接受 `separate` 参数，并同步缺少分离模型时的错误文案。

## Capabilities

### Modified Capabilities

- `subtitle-workflow`

## Impact

涉及 `src/library/subtitles/`、`src/library/separation.rs`、`src/view.rs`、`src/api/tasks.rs` 与 `core/src/prefs.rs`。前置为 `2026-12-10-align-edge-tts` 中完成的 `core/` 同步。无新增依赖。
