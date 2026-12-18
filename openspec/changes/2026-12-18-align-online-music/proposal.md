## Why

主线 `bgm-tauri2@8bca9ae` 新增在线音源聚合搜索与播放（F22）：四个平台插件并发搜索，LX 脚本经国内代理池拉取后在隔离运行时执行，在线音频按需解析、下载并缓存，在线收藏单独落盘到 `online-favorites.json`，设置页可配置默认代理与代理池。

GPUI 当前同步到 `8bca9ae` 之前的 `87599da`，缺少 F22 的全部能力：`core/` 没有代理偏好字段，`src/` 没有在线音源模块，音乐库页没有「本地音源 / 在线音源」切换，设置页也没有代理配置页。播放队列、收藏和播放栏还只识别本地曲目，无法承载临时在线曲目。

## What Changes

- 将 `core/src/prefs.rs` 同步到 `bgm-tauri2@8bca9ae`，保留既有测试守卫，接入 `musicSourceDefaultProxy` / `musicSourceProxies` 与归一化规则。
- 新增 `src/music_source/`（网易云、QQ、酷我、酷狗四个平台插件）与 `src/music_source_adaptor/`（HTTP 校验、代理轮换、LX 脚本 QuickJS 兼容层、在线收藏、解析下载与缓存）。
- 音乐库新增「本地音源 / 在线音源」切换；在线页提供聚合搜索、平台与收藏筛选、各平台计数/耗时/错误、试听、顺序播放、随机播放、音源重新加载。
- 播放队列支持临时在线曲目：切歌时按需解析下载并缓存，快速切歌只保留最后一次选曲，解码失败时清理缓存并在下次重新解析；在线曲目不写入本地曲库。
- 在线收藏与本地收藏分离：持久化曲目信息、请求链接、音质和时间到配置目录的 `online-favorites.json`，播放栏与列表共用收藏状态。
- 设置页新增「在线音源」页，编辑并校验默认代理与代理池（1–16 条、去重、仅 HTTP(S) 且无查询参数 / 片段、非法回退默认），保存后重新加载音源生效。
- 对齐主线同批界面行为：本地分类横幅改为「顺序播放 / 随机播放」并按对应模式播放；侧栏「我的收藏」不再显示计数，在线模式下导航到在线收藏筛选。

## Capabilities

### Added Capabilities

- `online-music`

### Modified Capabilities

- `music-workspace`

## Impact

涉及 `core/src/prefs.rs`、`src/music_source/`、`src/music_source_adaptor/`、`src/view/online_music.rs`、`src/view.rs`、`src/library.rs`、`src/text_input.rs`、`src/icons.rs` 与根 `Cargo.toml`。新增直接依赖 `rquickjs`、`md-5`、`reqwest` 与 `uuid`，并启用 `tokio` 的 `macros` 测试特性。联网功能依赖音乐平台搜索接口、GitHub Raw 与可配置的国内代理；断网、代理或脚本失败时需要逐平台给出可读反馈，不影响其它功能。
