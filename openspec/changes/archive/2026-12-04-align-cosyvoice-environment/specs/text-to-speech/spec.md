## ADDED Requirements

### Requirement: CosyVoice3 CPU 运行环境

CosyVoice3 SHALL 验证 Python 3.11 和关键依赖，复用可用的虚拟环境，并支持修复损坏的环境。

#### Scenario: 发现或重建 Python 环境

- **WHEN** 用户准备或修复 CosyVoice3 环境
- **THEN** uv 复用或重建兼容虚拟环境，安装过程可取消，失败时显示命令的相关错误内容
