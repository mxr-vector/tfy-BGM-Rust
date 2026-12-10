## MODIFIED Requirements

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

## ADDED Requirements

### Requirement: Edge 在线朗读

系统 SHALL 提供 Edge 在线朗读，支持按语言和名称查找音色、取消任务及交付标准 WAV。

#### Scenario: 首次创建在线朗读

- **WHEN** 用户在无本地模型和 sherpa-onnx 的客户端选择 Edge 音色并发起生成
- **THEN** 系统提醒在线合成的数据流，并在成功后生成可试听和保存的 24 kHz WAV

#### Scenario: 取消任务或服务不可用

- **WHEN** 用户取消生成，或在线服务未返回音频
- **THEN** 系统展示取消或失败，保留之前成功生成的音频
