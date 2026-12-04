# 内存验收记录

基线为 `20c0eb2`。每个工作负载用同机、相同调试构建配置及同一套匿名输入做 AB／BA 两对起步，记录每轮冷却后趋势。用最终分支源码重跑任何受修复影响的负载。

| 负载 | 比较口径 | 当前证据 |
| --- | --- | --- |
| 启动及静置 | 空闲期最后 3 秒中位数、进程峰值 | 待配对。已验证采样器能读取真实内核计数。 |
| 曲库长列表、反复切页 | 真实输入滚动、按循环编号标记，冷却后取相同窗口 | 前轮仅有 RSS 短窗口；待双指标配对。 |
| 反复长音频切歌 | 同一组 120／150／180 秒 48 kHz 立体声 WAV，切到短曲暂停，每圈固定冷却 | 已准备配对脚本，等正确修复包。 |
| 大重复组 | 已建立的同一匿名索引，从真实入口展开，记录开组内峰值和退出后的回落 | 已有 1,801 项旧版与分页版 GUI 证据，待内存配对。 |
| 字幕直识别／双轨 | 同一段匿名 WAV、同一个模型及推理设置，工作子进程单列 | 仅有熟模型快照；待同条件任务及卸载测量。 |
| 生成语音 | 同一匿名脚本、声音和引擎，多次任务与冷却时间 | 待配对；在线引擎网络延时独立记录。 |

采样程序仅查询指定 PID 及其后代，用 macOS `proc_pid_rusage` 的 `ri_resident_size` 与 `ri_phys_footprint` 分别记录 RSS 和物理内存归属，另记进程到当时的物理峰值、各进程 CPU 和单调时钟。每个阶段的峰值来自对应时间窗采样，整进程峰值另列。短于 100 ms 的子进程可能未采到。各子进程的值单列，跨进程共享内存不宜直接作为物理占用总量。

在原生 HUD 诊断副本中单点确认 ASR 工作进程仍在驻留。内核采样显示当时约 1.0 GiB 的物理占用和约 16 MiB RSS，`vmmap -summary` 显示约 1.0 GiB 已换出、峰值约 1.4 GiB，其中 Malloc Large 约 832 MiB 已换出。本样本未包含配对负载和模型卸载。原始分类汇总在 `target/ux-perf/hud-unlock-fixed/asr-worker-vmmap.txt`。

在独立优化工作树编译采样器及运行相同长曲、同一冷却协议。使用新的结果目录及确认过的调试包。

`sh
xcrun clang -std=c17 -Wall -Wextra -Werror -O2 scripts/workspace-memory-sample.c -o target/ux-perf/workspace-memory-sample
PYTHONDONTWRITEBYTECODE=1 python3 scripts/workspace-memory-probe.py \
  target/ux-perf/TFY-BGM-Baseline.app target/ux-perf/TFY-BGM-UX-Perf-Hud-Verified.app \
  target/ux-perf/fixture-clean target/ux-perf/memory-playback-pairs \
  target/ux-perf/workspace-memory-sample --pairs 2 --cycles 5 --cooldown 12
`
