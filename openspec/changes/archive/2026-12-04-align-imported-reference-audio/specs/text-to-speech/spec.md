## ADDED Requirements

### Requirement: 导入参考音频文件

克隆引擎 SHALL 支持从本地选择 5–15 秒参考音频并转换为 16 kHz 单声道。

#### Scenario: 用文件准备克隆音色

- **WHEN** 用户为 CosyVoice3 或 ZipVoice 导入受支持的参考音频
- **THEN** 用户可试听，源文件保持原样，逐字稿经用户输入且有效后才能合成

#### Scenario: 导入时长无效的参考音频

- **WHEN** 音频短于 5 秒或长于 15 秒
- **THEN** 显示时长错误，并保留此前成功准备的音色
