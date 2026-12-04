# text-to-speech Specification

## Purpose

支持离线与本地模型管理下的文生语音合成、字幕脚本导入预览、内置及录音参考音色克隆、试听与 WAV 导出。

## Requirements

### Requirement: 合成输入与音色

文生语音 SHALL 支持 TXT、SRT 和 LRC，提供 Edge 在线朗读，并为 ZipVoice 和 CosyVoice3 提供本地克隆音色与模型管理。

#### Scenario: 先输入文本

- **WHEN** 用户打开文生语音页面且尚未提交合成任务
- **THEN** 页首显示输入、粘贴和导入入口，用户可以在生成前输入内容并预览脚本

#### Scenario: 预览字幕脚本

- **WHEN** 导入或粘贴有效字幕脚本
- **THEN** 预览显示文本和时间轴；无效时间码显示原因

#### Scenario: 准备并选择音色

- **WHEN** 用户准备模型并选择内置或适用的录音音色
- **THEN** 显示模型状态，录音限 5–15 秒并要求对应文本，权限或录音错误可恢复

### Requirement: 合成与交付

合成 SHALL 支持可取消的进度，保留采样率，输出最长 30 分钟的归一化 WAV，可试听和另存。

#### Scenario: 时间槽与取消

- **WHEN** 合成字幕时间轴且某段在压缩后仍超出明确的时槽
- **THEN** 报告失败段；取消后本次结果不发布，已有成功结果可访问

#### Scenario: 合成长脚本

- **WHEN** 有效脚本生成的音频超过 15 秒且在 30 分钟输出上限内
- **THEN** 生成完整 WAV，保留时长和采样率，结果可试听与另存

### Requirement: CosyVoice3 CPU 运行环境

CosyVoice3 SHALL 验证 Python 3.11 和关键依赖，复用可用的虚拟环境，并支持修复损坏的环境。

#### Scenario: 发现或重建 Python 环境

- **WHEN** 用户准备或修复 CosyVoice3 环境
- **THEN** uv 复用或重建兼容虚拟环境，安装过程可取消，失败时显示命令的相关错误内容

### Requirement: 导入参考音频文件

克隆引擎 SHALL 支持从本地选择 5–15 秒参考音频并转换为 16 kHz 单声道。

#### Scenario: 用文件准备克隆音色

- **WHEN** 用户为 CosyVoice3 或 ZipVoice 导入受支持的参考音频
- **THEN** 用户可试听，源文件保持原样，逐字稿经用户输入且有效后才能合成

#### Scenario: 导入时长无效的参考音频

- **WHEN** 音频短于 5 秒或长于 15 秒
- **THEN** 显示时长错误，并保留此前成功准备的音色

### Requirement: Edge 在线朗读

系统 SHALL 提供 Edge 在线朗读，支持按语言和名称查找音色、取消任务及交付标准 WAV。

#### Scenario: 首次创建在线朗读

- **WHEN** 用户在无本地模型和 sherpa-onnx 的客户端选择 Edge 音色并发起生成
- **THEN** 系统提醒在线合成的数据流，并在成功后生成可试听和保存的 24 kHz WAV

#### Scenario: 取消任务或服务不可用

- **WHEN** 用户取消生成，或在线服务未返回音频
- **THEN** 系统展示取消或失败，保留之前成功生成的音频
