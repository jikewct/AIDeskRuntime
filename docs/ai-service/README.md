# AIService 设计草案

**调用方围绕会话工作。** 打开聊天窗口、查看第几轮、定位某条消息都调用 `ai.session.get`。在同一请求上加 `watch: true` 即可持续接收变化。项目树使用 `ai.session.list` 并按需监听，避免下载每个会话的正文。

先看 [对外接口和参数组合](api.md)，再看 [会话、轮次与消息模型](data-model.md) 和 [持续订阅报文](streaming.md)。本目录定义一套独立的新协议，尚未实现。下表展示目标调用方式。

| UI 操作 | 方法 | 关键参数 |
| --- | --- | --- |
| 查看设备上的会话 | `ai.session.list` | `{}` |
| 监听项目下的会话状态 | `ai.session.list` | `project_id, watch: true` |
| 在项目中开始对话 | `ai.session.create` | `project_id` |
| 打开并跟随会话 | `ai.session.get` | `session_id, watch: true` |
| 查看第 10 轮及其消息 | `ai.session.get` | `session_id, turn_no: 10` |
| 查看一条消息 | `ai.session.get` | `session_id, item_id` |
| 上翻历史 | `ai.session.get` | `session_id, before` |
| 修改标题、模型或推理强度 | `ai.session.update` | `session_id, patch` |
| 发送消息 | `ai.session.send` | `session_id, turn_id, input` |
| 停止指定轮次 | `ai.session.cancel` | `session_id, turn_id` |
| 关闭窗口 | `ai.session.unsubscribe` | `subscription_id` |
| 移除会话 | `ai.session.remove` | `session_id` |

## 分工

```text
Electron UI → Electron 主进程 → 本机 Runtime → 目标 Runtime → Codex App Server
           UI 团队负责 SDK      本地 IPC      可选 QUIC       原生协议
```

- Electron 主进程持有连接凭据，向 Renderer 提供受限业务操作。TypeScript SDK、窗口管理和视图缓存由 UI 层实现。Runtime 交付 JSON 协议、错误语义和可验证的报文示例。
- 每条连接选定一个目标 Host。它可以同时服务多个项目和多个会话。Host 负责会话归属、授权、执行、持久化和订阅。仅考虑 Codex。
- 项目管理由 ProjectService 负责。AIService 管理会话，按 `session_id` 反查项目。只有创建会话或按项目筛选时才要求项目标识。
- 一次读取和持续监听共用首个结果。读请求没有业务写入副作用。发送、取消、移除和权限审批分别授权，查询参数不会触发这些操作。

## 实施顺序

| 阶段 | 交付内容 | 验收方式 |
| --- | --- | --- |
| 1. 会话定位 | 连接、模型目录、创建、列表、查询、更新和移除 | 仅凭会话 UUID 定位项目。隐藏和越权资源不可读取 |
| 2. 执行与记录 | 发送、取消、稳定轮次序号、结构化消息、分页 | 按轮次编号和消息 ID 检索。工具前后两条回复保持独立，重试不会新增轮次 |
| 3. 持续监听 | `get` 和 `list` 的 `watch`、增量、重连和重置 | 读取与监听之间无遗漏。慢客户端不阻塞其他窗口，取消监听后任务继续 |
| 4. 可选扩展 | 计划、用量、交互请求、分支、原生记录 | 每项单独公布能力和权限。未实现的操作返回明确错误 |

接口不要求版本映射、双写或自动降级。现网实现和已有数据的处置不属于本设计。
