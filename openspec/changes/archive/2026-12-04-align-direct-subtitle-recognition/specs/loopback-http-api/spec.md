## MODIFIED Requirements

### Requirement: 后台任务

服务 MUST 为字幕生成、人声分离和 ASR 模型加载提供异步提交、详情和进度查询，并复用界面的模型与媒体处理流程。

#### Scenario: 提交与重复检测

- **WHEN** 客户端提交有效任务并在其完成前重复提交
- **THEN** 首次返回 202、任务快照及指向详情的 `Location`，重复提交返回 409

#### Scenario: 查询与进度

- **WHEN** 客户端按类型或状态筛选任务，或订阅某个任务进度
- **THEN** 列表返回符合条件的任务，单任务流从当前状态开始推送，并在发送终态后关闭

#### Scenario: 任务失败

- **WHEN** 正在执行的任务失败
- **THEN** 详情保留错误，事件流发送 `failed`，队列继续执行后续任务

#### Scenario: 请求直接识别字幕

- **WHEN** 客户端为曲目提交 `separate: false`
- **THEN** 服务在未指定分离模型时接受任务，成功结果的 `separation` 为 `null`
- **WHEN** 客户端省略该字段或传入 `true`
- **THEN** 服务继续要求提供分离模型
