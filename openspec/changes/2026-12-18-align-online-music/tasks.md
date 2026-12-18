## 1. 共享核心与依赖

- [x] 1.1 将 `core/src/prefs.rs` 同步到 `bgm-tauri2@8bca9ae`，保留既有 macOS 测试守卫；除满足 `cargo fmt` 的一处换行外与主线一致
- [x] 1.2 在根 `Cargo.toml` 增加 `rquickjs`、`md-5`、`reqwest`、`uuid`，并启用 `tokio` 的 `macros` 特性
- [x] 1.3 在 `Library` 中接入在线音源代理偏好的保存方法并确认归一化生效

## 2. 在线音源后端

- [x] 2.1 移植 `src/music_source/` 四个平台插件（网易云 / QQ / 酷我 / 酷狗的搜索与 `musicInfo` 适配）
- [x] 2.2 移植 `src/music_source_adaptor/`：HTTP 工具与公网地址校验、代理轮换与脚本缓存、QuickJS LX 兼容层、收藏持久化、音频解析下载与缓存失效
- [x] 2.3 增加进程级 tokio 运行时、CryptoProvider 安装与事件通道桥接
- [x] 2.4 编写并通过后端单元测试（代理归一化与轮换、脚本校验与缓存、LX 脚本取链、收藏去重与并发、缓存扩展名与音质选择）

## 3. GPUI 界面与播放

- [x] 3.1 新增 `src/view/online_music.rs` 状态与视图：本地/在线切换、库内搜索模式、平台与收藏筛选、计数/耗时/错误展示、音源加载与重新加载
- [x] 3.2 接入在线试听、顺序播放、随机播放与队列临时曲目，按需解析下载、快速切歌去重与缓存失效重解析
- [x] 3.3 接入在线收藏列表、收藏切换、播放栏收藏与在线曲目信息，`online-favorites.json` 持久化且不影响本地曲库/收藏
- [x] 3.4 设置页新增「在线音源」页，完成默认代理与代理池输入、校验、恢复默认、保存与重载
- [x] 3.5 对齐侧栏收藏导航/计数、顶部搜索与本地分类横幅顺序/随机播放行为，补充 `headphones` 图标

## 4. 文档与验收

- [x] 4.1 更新 `README.md`、`openspec/roadmap.md`、`openspec/upstream-sync.md` 与 `docs/ui-design.md`
- [x] 4.2 运行 `cargo check --workspace --all-targets`、`cargo fmt --all -- --check` 与 `cargo test --workspace`
- [x] 4.3 联网实测在线音源脚本加载、四平台搜索、解析下载播放与在线收藏持久化，验证设置页代理保存重载
- [x] 4.4 运行 `openspec validate 2026-12-18-align-online-music --strict`

验证摘要：

- `core/src/prefs.rs` 与 `origin/bgm-tauri2` 仅差一处 rustfmt 换行；`audio_index.rs`、`library.rs` 的 macOS 测试守卫保持不变。共享偏好字段数 38 → 40，`settings::tests::music_source_proxies_normalize_dedupe_and_fall_back_to_defaults` 覆盖去重、截断与回退。
- 常规测试 220 个通过（8 个忽略）；在线音源单测覆盖 QuickJS 真实 LX 脚本取链、工作线程 drop 退出（1 秒内）、失控定时回调在数秒内取链超时并可 Shutdown 回收、本地 HTTP 代理轮换、脚本缓存命中/强制刷新、逐跳重定向公网校验、收藏并发、缓存校验与路径限制、选择代际/pending、任务 panic 失败事件与虚拟曲目淘汰；另有 `#[ignore]` 的 26 秒空闲定时器跨取链超时测试单独执行通过（原验证 13:23:21–13:23:48 CST，本轮重跑仍通过）。
- `#[ignore]` 联网测试复跑（2026-12-18 13:23:53–13:24:09 CST，`TFY_LIVE_MUSIC_PROXY=https://ghproxy.net/`）：`live_prepare_search_and_fetch` 四平台脚本就绪（重试后仍全部就绪），搜索各返回 20 条（370/467/536/398 ms），netease 下载 10,831,725 B（10.3 MiB），收藏新增记录请求链接与音质、取消不解析；`live_resolve_each_platform` netease 263 ms 下载 9,550,125 B（9.1 MiB）、QQ 424 ms 下载 5,807,856 B（5.5 MiB），kuwo 取链成功但音频 HTTP 410，kugou 未返回可播地址。当前网络下默认代理 `gh.llkk.cc`、`github.moeyy.xyz`、`gh.api.99988866.xyz`、`ghp.ci` 超时，`ghproxy.cn` 返回网页，`ghproxy.net` 可用。
- 原生隔离验收（`TFY_BGM_CONFIG_DIR=/tmp/tfy-online-verify/config`）：本地/在线切换与各自搜索词保留；平台筛选计数；四平台搜索展示数量/耗时/失败原因；试听与队列点播/切歌（队列 80 首临时在线曲目、当前高亮、按需下载缓存）；快速切换只保留最后选曲；删除缓存文件后重新解析并播放；播放栏在线收藏新增/取消、`online-favorites.json` 记录请求链接/音质/时间且本地 `favorites` 为空；重启后在线收藏恢复；设置页非法代理提示、保存反馈与 `prefs.json` 更新；脚本缓存落在 `<config>/cache/music-source/`。
- 复检修复：音源重载关闭旧 LX 线程并支持线程退出探针（原生重载前后线程数 19 → 19，不增长）；reqwest 重定向逐跳校验公网地址并补本地 302 拒绝单测；在线队列切歌先检查缓存文件存在性；解码资源上限错误保留缓存；LX 每轮 JS 执行前按 6 秒重设中断 deadline，定时回调失控时清理定时器并返回取链超时、线程可正常 Shutdown（已补 6.2 秒单测，26 秒空闲定时器测试仍通过）；虚拟曲目淘汰保留队列、在线收藏、当前曲目、loading/pending 在途项，并在 ListPlayReady 写入缓存路径前重建曲目，避免搜索/收藏/重扫/移出队列期间静默不播放；智能随机借用队列曲目；下载缓冲不再复制；播放任务 panic 由 Drop 哨兵补发失败事件。
- 提交前评审修复：新增代码 clippy 警告清零（let 链、`SearchFn` 类型别名、while let、`quality_for` 直接返回等，`online_filter_chip` 以 allow 保留多参签名）；AGENTS.md 核心基线号更正为 `8bca9ae`，README 设置页名更正为「语音模型」；在线行在队列按需解析期间显示「获取中」并忽略点击，与主线禁用行为一致。复跑 check/fmt/test（应用 220 + 核心 130 通过）、clippy（新文件零警告）与 26 秒忽略测试均通过；`core/` 与主线 `8bca9ae` 整目录比对确认仅 prefs.rs 一处换行与既有 macOS 测试守卫差异。
- 验证缺口：真实厂商接口波动较大（本机复跑中 kuwo 音频地址返回 410、kugou 未返回可播地址、QQ 部分曲目取链失败并触发既有自动跳过），未对每个平台的每首曲目做长时稳定性测试；原生验收仅覆盖 1240×820 窗口；远程封面未实现，在线列表使用平台色封套占位。
