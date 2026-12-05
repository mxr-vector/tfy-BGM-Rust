# TFY BGM GPUI 性能与交互阶段验收

本轮从 `sync/bgm-tauri2@20c0eb27205dbe7493197f5d234577d9101bcc4c` 建立本地分支 `improve/gpui-performance-interaction`。当前完整签名调试包来自 `339ebf1`。独立工作树为 `/Users/acerola/Dev/Rust/tfy-bgm-gpui-ux-perf`。包位于 [TFY-BGM-UX-Perf-Cancel.app](../target/ux-perf/TFY-BGM-UX-Perf-Cancel.app)。

## 同机对照

基线和性能候选均为签名调试包，使用同一台 Mac、深色外观、静音、同一套 1,802 首匿名 WAV。五对交错运行按 AB／BA 排序，每个 CPU 和 RSS 区间为 3 秒。本表来自此前的分页签名版本 `a1b83c4`。

| 指标 | 基线中位数 | 候选中位数 |
| --- | ---: | ---: |
| 曲库播放 CPU，占单核 | 39.54% | 29.56% |
| 空闲 CPU，占单核 | 6.30% | 4.98% |
| 曲库播放 RSS | 146.3 MiB | 144.4 MiB |
| 空闲 RSS | 145.4 MiB | 143.8 MiB |
| 回环 API 就绪 | 387.6 ms | 346.9 ms |
| 播放开始，回环采样 | 38.3 ms | 17.0 ms |
| 下一首开始，回环采样 | 28.8 ms | 28.1 ms |

曲库播放 CPU 五轮都低于基线范围，约降 25%。前一个性能候选的五对交错复测为 39.54% → 27.57%。只开启曲库缓存时，播放 CPU 没下降，但配对主线程采样中 `Library::visible` 从 18 个样本降到 0。五轮实际短时切页，末轮之后第 1–6 秒 RSS 中位数为 193.06 和 192.22 MiB。启动速度和长期内存趋势仍待确认。原始对照在 `target/ux-perf/interleaved-final/`、`target/ux-perf/interleaved-overnight/` 与 `target/ux-perf/navigation-{baseline,candidate}/`。

两份 Instruments App Launch 记录已保存于 `target/ux-perf/app-launch-traces/`。采样间隔有工具警告，候选缺少 Foreground 事件。Animation Hitches 对实际翻页、切页和长列表录制 55 秒，结束后约五分钟未完成封装，导出返回 Document Missing Template Error（退出码 10）。因此尚无首个可操作帧、各页首帧和帧卡顿的同条件对照。回环数值只表示应用接口或播放状态可观察的时间。

## 签名 App 回归

| 流程 | 实际观察 |
| --- | --- |
| 曲库、播放、歌词 | 搜索命中 60 首并滚到第 41 首。匿名歌曲收藏与取消后列表同步。两首队列点选切歌、关闭、暂停、点击定位到 0:03。真实歌词页显示 ASR 结果及当前行高亮。 |
| 字幕 | 直接识别状态跟随首轮与重做，字幕预览显示真实 SRT/LRC。合法结束时间会清除旧校验，保存成功。完整人声分离与运行中取消待验证，当前直接识别无取消入口。 |
| 文生语音 | 三步工作区。键盘打开脚本编辑及切换引擎，格式错误可恢复。取消任务后可以重试，切页返回保留结果。试听控件切换与原生保存通过，导出的 24 kHz PCM WAV 经 ffprobe 为 5.897 秒。 |
| 输出设置 | 在隔离配置添加和移除 BlackHole 2ch，原地显示成功反馈。六个设置页均打开过，设置持久性需按控件继续验证。 |
| 音频工具 | 1,803 首的索引任务跨页继续至零失败。按文件进行匿名音频搜索得 100% 同一录音，位置 0:00。原版展开大重复组时 CUA 30 秒超时，系统样本指到主线程构建整组。新版同一组 1,801 个文件可打开、翻页、选择、翻回和收起。另用 16＋2 首的匿名库验收末页、跨组选择、最后一份保护和取消移动。 |
| 节目单与歌单迁移 | 停用的匿名节目从校验、选曲、排期到保存、展开均通过。匿名无效歌单可录入、显示错误并清空，有效来源待测。 |

[控件验收矩阵](performance-interaction-controls.tsv) 在 2c0b703 形成 260 行，含页面、控件族与部分异常态，当时 55 行取得完整 GUI 行为结果，12 行取得部分 GUI 结果，另有 1 行只观察到 GUI 结构、3 行有 App API 证据、3 行有系统采样证据、2 行明确受阻、184 行待执行。原生截图在此任务的原生操作工具结果中，测试目录没有独立截图文件。麦克风、登录项、系统状态栏图标实例数和 HUD 按钮缺少原生验收，窗口缩放、设置与其他分支仍有未执行项。夹具没有使用私人曲库，播放测试保持静音。

## 本地提交和复跑

曲库性能 `403368b`、`5b2bba6`。文生语音与设备 `346bebd`、`62f9c9e`、`de31bbe`。字幕 `093fabc`、`021a348`、`7c4c846`。大重复组 `a1b83c4`。

在优化 worktree 运行，性能脚本为每次运行新建隔离配置及结果目录。状态枚举保存在 [检查点](../openspec/performance-interaction-checkpoint.md)。

```sh
cargo fmt --all -- --check
cargo check --locked --offline --workspace --all-targets
cargo test --locked --offline --workspace
codesign --verify --deep --strict target/ux-perf/TFY-BGM-UX-Perf-Duplicates.app
python3 scripts/workspace-perf-fixture.py target/ux-perf/recheck-fixture target/ux-perf/recheck-fixture/config
PYTHONDONTWRITEBYTECODE=1 python3 scripts/workspace-perf-probe.py \
  target/ux-perf/TFY-BGM-Baseline.app target/ux-perf/recheck-fixture target/ux-perf/recheck-pairs \
  --compare-app target/ux-perf/TFY-BGM-UX-Perf-Duplicates.app --runs 5 --sample
```

最新格式和全目标检查通过，离线工作区测试 305 通过、6 个原有忽略、0 失败，macOS 调试构建和 ad-hoc 签名验证通过。两个原始工作树均干净。所有提交留在本地优化分支，已安装应用保留原样。

## HUD、菜单栏与切页接续

- `ad94b39` 修复锁定后解锁入口消失及歌词样式窗口的悬停样式崩溃。签名候选验证真实锁定、播放设置的解除锁定、歌词和高亮，以及样式控件和重置。旧包崩溃和一次带错探针的包都区分记录。最新有效 GUI 包为 [TFY-BGM-UX-Perf-Hud-Styles.app](../target/ux-perf/TFY-BGM-UX-Perf-Hud-Styles.app)。
- 候选常规签名包实际操作了菜单栏开关和同配置第二次启动。系统诊断包记录到三轮 0→1→0 且创建时可见，经二进制身份核查属于基线。之后在独立源码核验的候选包中，从设置实点三轮得到 0→1→0，创建时均可见。系统菜单命令待验收。
- 先前用共享 Cargo 输出目录构建两个帧探针，二进制审计确认标记为候选的包也含基线源码。两个日志 `target/ux-perf/{fb,fc}/gui.log` 仅保留为同一基线的两次真实切页。无有效候选对照或首帧结论。对应普通签名内存候选已核对功能标记与无探针标记，内存配对仍有效。

- 使用各自 Cargo 输出目录的签名基线与候选诊断包，在匿名库按 AB／BA 做五对独立进程启动。由进程内计时起点到首次 GPUI Render 中位数 338.5→329.6 ms，至下一显示回调 402.0→391.7 ms。首轮离散较大。这一批的单次 Metal 回调均返回 presentedTime 为 0。在 `target/ux-perf/metal-boot-verified` 保留十次日志、运行顺序和 `startup-frame-summary.json`。需以有有效呈现时间的测量补首帧与可操作时间。

### 被动启动呈现

改用持续监听正常绘制的签名探针后，基线 `20c0eb2` 与候选 `339ebf1` 的五对 AB／BA 独立启动均取得第一个非零 Metal 呈现时间。以应用进程内计时起点为准，中位数为 526.41→561.77 ms，基线范围 497.38–1,008.92 ms，候选 503.57–789.28 ms。配对差异横跨两个方向，无法据此确定启动变慢或变快。首个非零 drawable 对应呈现证据；首次实际可操作时间仍待验。原始十份日志、执行顺序和 `passive-startup-summary.json` 均在 `target/ux-perf/passive-startup-abba`。

### 真实侧栏呈现

两只源码身份核验过的诊断包分别点击七个侧栏入口各五次。两轮均采用深色、1240×820 pt、1,802 首匿名曲库和相同点击顺序。先跑候选，再跑基线，每个进程仅一个连续块。Metal 记录的是从应用路由处理器进入起，到实际 drawable 呈现。70 条原始时间留在 `target/ux-perf/{mb3,mv3}/gui.log`，共同汇总为 `target/ux-perf/native-routes-paired.json`。

| 入口 | 基线中位数 ms | 候选中位数 ms |
| --- | ---: | ---: |
| 收藏 | 40.37 | 39.49 |
| 节目单 | 40.63 | 38.39 |
| 字幕生成 | 39.87 | 38.47 |
| 音频工具 | 38.37 | 38.45 |
| 歌单迁移 | 40.15 | 38.45 |
| 文生语音 | 40.47 | 38.62 |
| 返回曲库 | 38.01 | 38.08 |
| 全部 35 次 | 39.87 | 38.45 |

样本区间有重叠，本轮只记录观察值。仍缺启动实际可操作时刻与滚动卡顿的同条件对照。按最新要求，暂停会继续发出原生批准卡的操作。

当前 260 行的证据统计如下。

| 证据 | 行数 |
| --- | ---: |
| 候选 App API | 1 |
| 候选 GUI | 59 |
| 候选 GUI（原生） | 3 |
| 候选 GUI（原生面板） | 2 |
| 候选 GUI＋AppKit | 1 |
| 候选 GUI＋外部计时 | 1 |
| 候选 GUI 部分 | 12 |
| 基线 GUI | 2 |
| 基线 GUI 结构 | 1 |
| 基线 GUI 部分 | 1 |
| 基线及候选 App API | 2 |
| 基线及候选系统采样 | 2 |
| GPUI 程序内 | 142 |
| 待执行 | 19 |
| 自动化部分 | 10 |
| 阻塞 | 2 |
| 总计 | 260 |

参见 [内存验收记录](performance-interaction-memory.md)。


## 文件权限回查

原生文件面板保存的匿名语音和随后经原生导入口播面板复制的 WAV 字节一致，经 ffprobe 复核为 PCM、24 kHz、5.897 秒。音频检索也已从真实文件入口选择该匿名 WAV，返回同一录音 100%。现有日志未发现这几个用例的文件权限拒绝。已记录的 30 秒超时发生在展开大重复组，线程采样指向界面构造。曲库导入、曲目音频导出和字幕文件面板取消的原生用例仍缺结果，测试使用默认模型配置时，App 的模型根目录会落在 `Downloads/bgm-models`，这是能触发下载目录提示的一条代码路径。当前没有记录能确认提示由哪个动作发出。旧测试的输入和输出音频均在优化工作树。补测改为显式指定临时模型目录，文件读写也继续使用工作树匿名输入和临时输出。

五项文件专项离线复跑通过，分别为五种格式的曲库导入、字幕媒体导入、FFmpeg 响度导出、字幕接口导出和五种参考音频导入。均使用程序内生成的匿名输入和临时输出。完整日志在 `target/ux-perf/fileio-regression.log`。

字幕取消修复 `339ebf1` 的签名 App 程序内回归完成。一次匿名生成成功，重做时切页并取消，旧 SRT 字节和时间戳保留，实际识别子进程退出；重新启用后第三次成功。该回归使用确定性的匿名子进程替身和真实发布流程，真实 Qwen 的性能见先前独立试验，使用真实模型时的取消待验。日志在 `target/ux-perf/subtitle-cancel-fixture-qa`。


## 文件操作报告的键盘回归

通过真实 GPUI 快捷键在批量移动报告上复现回车无效。修复后同一场景回车关闭报告并将焦点还给曲库，后续批量删除的取消与确认均可操作。修复前后日志分别是 `target/ux-perf/interaction-library_category_batch_and_empty-before-fix.log` 和 `target/ux-perf/interaction-library_category_batch_and_empty.log`。项目离线回归通过 305 项，6 项项目原有忽略。新签名包 `target/ux-perf/TFY-BGM-UX-Perf-Report.app` 的实入口加载两首匿名曲目。报告的原生键盘复验仍待执行。

后台批量导出随后复现了报告出现但键盘焦点仍在主区。焦点修复通过同一临时导出，报告自行取得焦点，回车关闭。分支最新调试包为 `target/ux-perf/TFY-BGM-UX-Perf-Report-Focus.app`，通过独立签名核对和匿名启动验证。原生报告交互仍未验。


当前 260 项为 65 项完整原生 GUI、13 项部分原生 GUI、161 项其他证据（包含 GPUI 程序内、App API、结构及采样）、2 项明确受阻、19 项待执行。

## 本轮原生验收（2026-12-05）

在已授权、无新批准卡的真实签名会话中补了第一批缺口，测试对象仍是 `TFY-BGM-UX-Perf-Report-Focus.app`，隔离曲库、配置与模型目录，播放静音。

- 原生文件面板：真实打开面板的 Esc 与 Cancel 两条取消路径、匿名 WAV 真实导入（16→17，字节一致、可解码）、真实保存面板导出到隔离空目录、取消导出不留半文件、取消后可重试。个人 `Downloads` 未被写入；导出面板每次默认落在个人 `Downloads`。
- 关闭弹层与菜单栏：真实点击红灯弹出「关闭听风吟」，选「最小化到菜单栏」后窗口隐藏、偏好更新；再次启动同一二进制可经单实例唤醒恢复窗口。系统状态栏图标在本机工具下无 AX 元素且无法截取，右键菜单仍未验。
- 语音模型：推理引擎为应用包随附，缺库安装路径在本签名包上无法触发；ASR 模型在隔离目录真实下载 941.3 MiB／9 文件并自动启用，完整性校验通过。
- 桌面歌词：真实模型下悬浮窗显示歌词与逐字高亮，锁定／解锁、样式窗口（字号落盘并生效）、只关样式窗保留悬浮窗、关闭悬浮窗清除偏好均通过；拖动与锁定后鼠标穿透未验。
- 启动→首次可用：外部计时候选 2.278–2.928 s、基线 2.285–2.899 s，区间完全重叠，且含工具固定开销，不宣称快慢；基线包身份本轮未复核。
- 测试桩修复：`src/library/asr/download.rs` 在 macOS 上 `accept()` 继承非阻塞标志导致读请求立即 `WouldBlock`，并行负载下偶发失败；改为显式阻塞并按截止时间重试后，同负载 12/12 通过。
- 证据层复核：239 行非待执行项中仍有 111 行（115 个 ID）的现有证据不是该功能的有效验收层，「162 项其他证据」不能整体视为已验收。

完整条件仍未满足，优化分支留在本地。
