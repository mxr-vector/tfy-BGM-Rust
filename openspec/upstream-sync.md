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
| `75e49b6` | CLAP 声纹、色度和融合召回 | 待移植 | 保留纯 Rust 指纹可用性，验证新版索引兼容、模型缺失回退、原音匹配和不同演绎候选。Windows/Linux 的 ORT 库 staging 不直接移植。 |
| `2afeb06` `8cef383` | 以声搜声录音保留原混音，录音提示更新 | 待核实原生采集与文案 | GPUI/CPAL 默认音频输入不引入 Web Audio 的消回声、降噪和自动增益，麦克风入口和时长限制仍可用。 |
| `5dd2c10` | 长选项列表可搜索 | 已对齐主要长列表场景，Edge 音色可按语言、地区和名称搜索。 | 音色等长列表支持按名称搜索，清除查询恢复列表，键盘可选。 |
| `dc03d38` → `ed88504` → `2c39a3b` | 最终改为独立 `bgm.zip` 与新的默认曲库位置 | 已对齐最终独立曲库与默认目录。 | 新配置优先使用 macOS 用户目录，可显式选择解压位置，既有偏好与多文件夹保留。包内无仓库版权音频。 |
| `76ae9c8` `9d47c90` 及发版提交 | Windows 绿色版模型校验、脚本修复、CI、版本 | 平台专有。GPUI 已有 macOS 模型随包路径，待复核目标行为。 | 检查已有模型资源、签名与离线入口。 |
| `8a566b2` | 版本回退 | Tauri 发行版本专有 | GPUI 独立版本。 |

## 执行记录

- 第一批已提交 `0a7e9fc7236a03af029c65aac020bba03e2c640c`，提交主题为 `feat: 对齐主线 425929e 的字幕直识别与素材导入`。已验收默认分离契约、兼容旧偏好、直接识别、发布后清理旧分离产物、记录改名及编辑、批量视频音轨提取和部分失败。
- `cargo check --locked --offline --workspace --all-targets`、`cargo fmt --all -- --check`、`cargo build --locked --offline` 通过。工作区测试通过 280 个，另有 1 个既有测试被忽略。
- 独立 GPUI 实例通过 HTTP 加载本机 Qwen3-ASR 与 sherpa-onnx 2.0.2，直识别匿名合成口播得到 1 段字幕，SRT/LRC 均落盘，无分离音轨，源 WAV 校验值一致。原生文件选择器未手测。
- 提交后工作区应为干净状态，忽略的 `target/` 内保留测试日志及可复跑的匿名口播验证脚本。
- 第二批已提交 `98e2def905f2d1ef9352225d3e9069c42ed61872`，提交主题为 `feat: 对齐主线 ed88504 的独立曲库分发`。通过离线 Cargo 检查、280 个测试、匿名 ZIP 归档检查以及已签名的 macOS 调试包验证。GPUI 原有 APFS 测试守卫保留。
- 第三批已提交 `bf77a245d153e8ef6366296383662e1889a27155`，提交主题为 `fix: 对齐主线 CosyVoice3 Python 环境修复`。使用固定 uv 0.9.26 与 Python 3.11.15 实测临时环境重建、复用和依赖检查。Cargo 检查、280 个常规测试通过。没有在已有 CosyVoice3 模型目录重装依赖或重复验证全量模型合成。
- 第四批已提交 `77244cc77d1d2ef2afdedfda8e0c543da8a6d597`，提交主题为 `feat: 对齐主线 026163d 的参考音频导入`。五格式匿名音频、时长边界、原文件保留、281 个常规测试与 Cargo 检查通过。
- 第五批对应本检查点所在提交，提交主题为 `feat: 对齐主线 026163d 的 Edge 在线朗读`。使用主线锁定的 `edge-tts-rust 0.1.7`，匿名连通性验收覆盖在线音色列表和成功生成 24 kHz WAV，取消保留既有结果。常规测试 281 个通过。原 Kokoro 模型文件保留。
- 下一任务：为 `75e49b6` 接入 CLAP 及旋律复核。已核实固定主线模型文件和本机 macOS ONNX Runtime 1.28.2。主线的 Rust 包 rc.15 要求 Rust 1.92；继续以 rc.12 的 API 24 接入现有运行库，保留 GPUI 的 Rust 1.91 门槛。
