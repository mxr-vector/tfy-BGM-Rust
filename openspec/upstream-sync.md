# 上游同步检查点

- 上游仓库：`/Users/acerola/Dev/Rust/tfy-bgm`，本地 checkout 为 `bgm-tfy-rust@203c6415a897bce457f8c9c948890c70975db730`，工作区干净。该旧分支与缓存跟踪引用一致，无本地领先提交。HTTPS origin 的定向 fetch 返回 `couldn't find remote ref refs/heads/bgm-tfy-rust`。
- `AGENTS.md` 指定重建后的 `bgm-tauri2` 为主线。在上游仓库定向 fetch 成功，建立 `refs/remotes/origin/bgm-tauri2`。本轮固定目标为 **`8a566b24ac61ab87c117a3754694a5aabb1097f5`**。祖先基线 `0f2cc01996f8b333396df437c1f79dc14f0160f4` 来自 GPUI `2ae133d` 的交接。GPUI 原仓库 origin 使用同一 Gitee 仓库的 SSH 地址，缓存主线为 `dc03d38`。
- GPUI 基点 `83c520f64ed20ed782123b0d85eaee990aa3311c` 比 GPUI 跟踪分支领先一笔，保留其 CosyVoice CPU 运行环境安装修复。原 GPUI 分支 `bgm-gpui` 与工作区干净。工作分支 `sync/bgm-tauri2`，独立 worktree `/Users/acerola/Dev/Rust/tfy-bgm-gpui-upstream-sync`。本轮只在本地提交。
- 复跑以固定 SHA 审阅差异：`git -C ../tfy-bgm log --oneline 0f2cc01..8a566b2`。完成后再检查远端后续增量。

## 业务行为矩阵

| 上游提交 | 业务变化 | GPUI 状态 | 验收 |
| --- | --- | --- | --- |
| `425929e` | 字幕可跳过人声分离、偏好记忆、HTTP 参数和字幕交付契约 | 已对齐 | 默认仍走双轨分离。关闭后原始音频识别，生成可编辑导出的 SRT/LRC 并正确处理旧分离交付物。HTTP 省略参数兼容旧客户端。 |
| `425929e` | 字幕页批量导入口播音频和视频 | 已对齐 | 复用 GPUI 多目标导入。支持音频原样导入、视频提取首条音轨、部分失败提示、源文件保留与选中成功导入的曲目。 |
| `5b103d6` `598e862` | CosyVoice 用 uv 发现 Python、验证环境、兼容新版 venv 参数 | 已对齐。复用 `83c520f` 的进度、取消和 stderr 处理。 | 兼容现有 CPU 运行环境、缺失和损坏环境以及重新安装，保留错误正文和取消行为。Windows CUDA 专有部分不适用于 macOS。 |
| `026163d` | Edge 在线朗读替代 Kokoro；支持导入参考音频；偏好契约 | 已对齐参考音频、Edge 在线朗读和共享偏好。 | 在线声音可选、取消和失败明确、生成 WAV 可试听与保存。参考音频从五种格式导入，不修改源文件。既有 ZipVoice、CosyVoice3 配置继续有效。 |
| `75e49b6` | CLAP 声纹、色度和融合召回 | 已对齐并使用实机 ONNX Runtime 验证 | 保留纯 Rust 指纹可用性，验证新版索引兼容、模型缺失回退、原音匹配和不同演绎候选。Windows/Linux 的 ORT 库 staging 不直接移植。 |
| `2afeb06` `8cef383` | 以声搜声录音保留原混音，录音提示更新 | 已核实 CPAL 原生处理、5–30 秒限制与参考录音文案。匿名数据经过录音查询路径；未启用真实麦克风。 | GPUI/CPAL 默认音频输入不引入 Web Audio 的消回声、降噪和自动增益，麦克风入口和时长限制仍可用。 |
| `5dd2c10` | 长选项列表可搜索 | 已对齐 `searchable` 实际使用的 Edge 音色列表，支持语言、地区和名称搜索。 | 音色等长列表支持按名称搜索，清除查询恢复列表，键盘可选。 |
| `dc03d38` → `ed88504` → `2c39a3b` | 最终改为独立 `bgm.zip` 与新的默认曲库位置 | 已对齐最终独立曲库与默认目录。 | 新配置优先使用 macOS 用户目录，可显式选择解压位置，既有偏好与多文件夹保留。包内无仓库版权音频。 |
| `76ae9c8` `9d47c90` 及发版提交 | Windows 绿色版模型校验、脚本修复、CI、版本 | Windows 脚本与 CI 专有；对应的 macOS 包已用固定上游三种分离资源校验。 | 检查已有模型资源、签名与离线入口。 |
| `8a566b2` | 版本回退 | Tauri 发行版本专有 | GPUI 独立版本。 |
| `203c641`（旧分支） | 空闲时播放可见列表第一首，曲目更多操作入口 | GPUI 已有原生入口，品牌与样式属于旧 Web 布局。 | 保留 GPUI 的播放、菜单和独立批量选择行为。 |

## 执行记录

- 第一批已提交 `0a7e9fc7236a03af029c65aac020bba03e2c640c`，提交主题为 `feat: 对齐主线 425929e 的字幕直识别与素材导入`。已验收默认分离契约、兼容旧偏好、直接识别、发布后清理旧分离产物、记录改名及编辑、批量视频音轨提取和部分失败。
- `cargo check --locked --offline --workspace --all-targets`、`cargo fmt --all -- --check`、`cargo build --locked --offline` 通过。工作区测试通过 280 个，另有 1 个既有测试被忽略。
- 独立 GPUI 实例通过 HTTP 加载本机 Qwen3-ASR 与 sherpa-onnx 2.0.2，直识别匿名合成口播得到 1 段字幕，SRT/LRC 均落盘，无分离音轨，源 WAV 校验值一致。原生文件选择器未手测。
- 提交后工作区应为干净状态，忽略的 `target/` 内保留测试日志及可复跑的匿名口播验证脚本。
- 第二批已提交 `98e2def905f2d1ef9352225d3e9069c42ed61872`，提交主题为 `feat: 对齐主线 ed88504 的独立曲库分发`。通过离线 Cargo 检查、280 个测试、匿名 ZIP 归档检查以及已签名的 macOS 调试包验证。GPUI 原有 APFS 测试守卫保留。
- 第三批已提交 `bf77a245d153e8ef6366296383662e1889a27155`，提交主题为 `fix: 对齐主线 CosyVoice3 Python 环境修复`。使用固定 uv 0.9.26 与 Python 3.11.15 实测临时环境重建、复用和依赖检查。Cargo 检查、280 个常规测试通过。没有在已有 CosyVoice3 模型目录重装依赖或重复验证全量模型合成。
- 第四批已提交 `77244cc77d1d2ef2afdedfda8e0c543da8a6d597`，提交主题为 `feat: 对齐主线 026163d 的参考音频导入`。五格式匿名音频、时长边界、原文件保留、281 个常规测试与 Cargo 检查通过。
- 第五批已提交 `1b277e8a9026f8a5fe8fe41015cc2fc80f47a3ac`，提交主题为 `feat: 对齐主线 026163d 的 Edge 在线朗读`。使用主线锁定的 `edge-tts-rust 0.1.7`，匿名连通性验收覆盖在线音色列表和成功生成 24 kHz WAV，取消保留既有结果。常规测试 281 个通过。原 Kokoro 模型文件保留。
- 第六批对应本检查点所在提交，提交主题为 `feat: 对齐主线 75e49b6 的跨版本以声搜声`。固定 CLAP 权重经 SHA-256 确认，与 macOS ONNX Runtime 1.28.2 实测通过。使用 ort rc.12 的 API 24 保留 Rust 1.91 门槛。共享核心与固定目标逐文件比较，仅 `audio_index.rs` 和 `library.rs` 的测试部分存在兼容处理。
- 最终离线 Cargo 检查和 301 个常规测试通过。额外通过四个按需测试：uv 重建、Edge 在线朗读、CLAP 跨调与原指纹回退、主线真实曲库旋律对齐。默认 macOS APFS 的大小写冲突测试、本机 FFmpeg 缺 Chromaprint 时的主线合并分析测试保持跳过。两路 GPUI 匹配已通过本机查询入口与匿名样例验证。
- 隔离的 macOS 调试包位于 `target/macos/TFY-BGM.app`。签名验证通过，CLAP 权重 SHA-256 一致，三种分离资源逐字节一致。由签名应用通过回环接口加载 Qwen3-ASR、发现并使用随包 UVR，再将同一匿名曲目改为直识别。两个流程均成功。直识别后清除旧双轨，保留 SRT/LRC，源 WAV 校验值一致。
- 远端完成后复核：Gitee `ls-remote` 返回 `refs/heads/bgm-tauri2` 仍为 `8a566b24ac61ab87c117a3754694a5aabb1097f5`，旧 `bgm-tfy-rust` 无结果。当前固定目标的适用业务已完成。
- 工作状态：本轮提交均在 `sync/bgm-tauri2`，两边原 checkout 干净且保持原 HEAD，独立同步 worktree 在最终提交后干净。验证边界为真实麦克风和原生文件选择器未逐项手测，未重装已有 CosyVoice3 模型。后续增量从 `8a566b2` 比较。

## 8bca9ae 同步轮（在线音源）

- 对照基线：`origin/bgm-tauri2@8bca9ae`（`1.0.0-tauri`），区间 `87599da..8bca9ae`。`core/src/prefs.rs` 同步主线的字段与归一化逻辑，仅一处 rustfmt 换行差异以满足 `cargo fmt --check`；既有 macOS 测试守卫仍保留在 `audio_index.rs` 与 `library.rs`。
- 偏好字段 `musicSourceDefaultProxy`（默认 `https://gh.llkk.cc/`）与 `musicSourceProxies`（默认 6 条池）加入共享偏好，归一化拒绝查询参数/片段、长度 >256 与非 HTTP(S)，代理池去重并截断 16 条，非法时回退默认池，字段数 38 → 40。
- `src/music_source/` 与 `src/music_source_adaptor/` 按主线移植并去掉 Tauri `AppHandle`、asset 协议放行与应用缓存目录；使用进程级 tokio 运行时与事件通道回到 GPUI 主循环。GPUI 缓存目录在隔离配置时为 `<config>/cache/`，否则为 `~/Library/Caches/tfy-bgm-gpui/`。
- 新增 `src/view/online_music.rs` 与主界面接入：本地/在线音源切换、在线关键词回车搜索、平台/我的收藏筛选与计数/耗时/错误、试听/顺序/随机播放、队列临时在线曲目、按需下载缓存与选择代际、解码失败清理并重取、在线收藏 `online-favorites.json`、设置页「在线音源」代理校验/保存/恢复默认/重载。本地分类横幅改为「顺序播放 / 随机播放」并持久化模式，侧栏收藏导航移除计数并支持在线收藏筛选。
- 未移植：主线 `5085740` 的 CSP 与 asset 协议放行（GPUI 无 WebView）；`2515562` 的壁纸模式 CSS 覆盖（Tauri 前端样式）；远程封面图加载（列表使用平台色封套占位）。
- 验证：`cargo fmt --all -- --check`、`cargo check --locked --workspace --all-targets`、`cargo test --workspace` 通过（应用 220 passed / 8 ignored，核心 130 passed / 1 ignored）。后端单测覆盖代理轮换、脚本缓存、QuickJS 取链、LX 工作线程退出、失控定时回调超时与 Shutdown 回收、空闲定时器跨取链超时、重定向逐跳校验、收藏并发、缓存校验与路径限制；虚拟曲目淘汰覆盖队列、在线收藏、当前曲目与在途下载。
- 联网复跑（2026-12-18 13:23:53–13:24:09 CST，`TFY_LIVE_MUSIC_PROXY=https://ghproxy.net/`）：`live_prepare_search_and_fetch` 四平台脚本就绪，搜索四平台各 20 条（370/467/536/398 ms），netease 下载 10,831,725 B（约 10.3 MiB），收藏请求链接持久化与取消通过；`live_resolve_each_platform` 中 netease（263 ms，下载 9,550,125 B / 约 9.1 MiB）与 QQ（424 ms，下载 5,807,856 B / 约 5.5 MiB）取链下载成功，kuwo 取链成功但音频地址返回 HTTP 410，kugou 取链未返回可播地址（此前一轮 QQ 发如雪下载 7,253,887 B / 约 6.9 MiB）。默认代理池在当前网络下 gh.llkk.cc 等节点超时，ghproxy.cn 返回网页，`ghproxy.net` 可用，配置可切换。
- 原生隔离验收（`TFY_BGM_CONFIG_DIR=/tmp/tfy-online-verify/config`，1240×820 调试包）：本地/在线切换与各自搜索词保留；平台筛选计数；四平台搜索数量/耗时/失败原因；试听与队列点播/切歌（队列 80 首临时在线曲目）、按需下载缓存、快速切换只保留最后选曲、删除缓存后重新解析播放；播放栏在线收藏新增/取消、`online-favorites.json` 记录请求链接/音质/时间且本地 `favorites` 为空、重启恢复；设置页非法代理提示与保存落盘；脚本缓存落在 `<config>/cache/music-source/`。音源重载线程数：进入在线页前 8 → 加载四平台后 24（含运行时阻塞池线程）→ 设置保存触发热重载后 19 → 再次重载仍 19，无持续增长。1020×680 最小窗口与长时稳定性待补。
- 复检补充修复：试听下载在途期间触发搜索、收藏变更、曲库重扫或移除非当前队列项时，虚拟曲目淘汰保留 `loading_key`、`pending_key` 与当前 key，且 `ListPlayReady` 先重建目标曲目再写入缓存路径，下载完成后正常开始播放；LX 每轮 JS 执行前重设 6 秒中断 deadline，定时回调死循环在 6 秒左右使取链返回超时、清理定时器并允许线程 1 秒内 Shutdown，空闲定时器跨 25 秒取链超时的 26 秒测试仍通过。
