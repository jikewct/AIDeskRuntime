# 资源定位与会话数据模型

[接口清单](api.md) · [同步协议](streaming.md)

## 1. ID 和作用域

**本次只调整新建项目与会话的 ID 生成规则。** 由目标 Host 生成标准 UUID，建议选用 UUID v7。其他现有 ID 继续按原含义使用。UI 不依赖 ID 格式推断时间、顺序或所属设备。

| 字段 | 范围 | 规则 |
| --- | --- | --- |
| `project_id` | 项目 | 新建使用 UUID，创建会话和按项目筛选时使用 |
| `session_id` | 会话 | 新建使用 UUID，在目标设备内可独立定位 |
| `turn_id` | 会话内一次发送 | 保留现有 UUID 和重试幂等语义。检索时带 `session_id` |
| `turn_no` | 单会话 | 建议新增，首次受理时从 1 递增。取消或失败保留编号，幂等重试不增加 |
| `item_id` | 单会话 | 传输为不透明字符串，具体生成规则待定，可采用递增编号。无需 UUID 或全局定位 |
| `order` | 单会话 | 消息首次出现时确定的稳定顺序，可使用创建事件序号。后续更新不移动消息 |
| `seq` | 单会话日志 | 延续现有递增事件序号，一条消息可对应多条事件 |
| `revision` | 单个 Item | 每次内容或状态变更递增，供局部更新校验 |
| `id`、`subscription_id` | 单条连接 | 分别关联 RPC 响应和订阅。断线后重新建立订阅 |
| `request_id` | 交互请求 | 用于匹配审批和用户输入，独立于 RPC 的 `id` |
| Codex 原生标识 | 提供方内部 | 保留 `threadId / turnId / itemId` 与业务资源的映射，客户端不可指定原生恢复标识 |

现有项目和会话的 32 位十六进制 ID，以及历史导入的合法 ID，均原样保留。读取时不强制 UUID 解析，不批量改库或重命名 `.ai/sessions/<session_id>.jsonl`。继续校验文件名、根目录及路径边界。

## 2. 定位与授权

`ai_sessions.id` 已是 [SQLite 独立主键](../../apps/aidesk-runtime/src/project_service/schema.sql)。会话级请求使用 `session_id` 查询所属项目，内部仍检查项目、会话的可见性和调用权限。通常的读取可以使用以下关联条件。

```sql
SELECT s.id, s.project_id, s.provider, s.resume_id, p.path
FROM ai_sessions AS s JOIN projects AS p ON p.id = s.project_id
WHERE s.id = ? AND s.hidden = 0 AND p.hidden = 0
```

恢复隐藏记录采用单独授权路径。执行前通过目标 Host 获取规范工作目录和会话占用，禁止由客户端提供路径代替归属校验。轮次和消息按 `session_id + turn_id` 或 `session_id + item_id` 定位。按第十轮查找时传 `session_id + turn_no=10`。

UUID 本身不携带设备地址。客户端跨设备收藏建议保存 `endpoint_id + session_id`，设备码用于建立路由，`expected_endpoint_id` 用于核对身份。跨设备全局资源目录不在 V2 首批范围。

## 3. 公开对象

线上的对象主键统一使用 `project_id / session_id / turn_id / item_id`。保留 V1 响应原有的 `id` 字段命名。V2 时间采用 Unix 毫秒，转换旧记录时按原始单位处理。JSON 数值计数器须在跨语言安全整数范围内，分页和同步游标均为字符串。

| 对象 | 字段 |
| --- | --- |
| `Session` | `session_id, project_id, title, provider, config, state, active_turn_id, last_seq, created_at, updated_at`。可选 `archived, pinned`。旧数据无创建时间时返回 `null` |
| `SessionStatus` | `session_id, project_id, provider, state, active_turn_id, last_turn_id, last_seq, config, error_code`。可选 `activity` |
| `Turn` | `session_id, turn_id, turn_no, state, model, reasoning_effort, started_at, finished_at, usage, error_code`。未知或尚未发生的值为 `null` |
| `Item` | `session_id, turn_id, item_id, type, state, revision, order, created_at, updated_at, content` |
| `Request` | `session_id, turn_id, request_id, type, state, content, choices, expires_at` |
| `Snapshot` | `session, items, has_before, before_cursor, current_requests, sync_cursor`。正文和状态对应同一同步位置 |

会话状态使用 `idle / starting / running / cancelling / completed / cancelled / failed / interrupted`。后续按能力增加 `waiting_approval / waiting_input`。`completed` 等终态描述最近一轮。归档、隐藏和置顶独立于执行状态。`config` 表示会话默认值，单轮实际配置读 `Turn`。

```json
{
  "session_id": "01941f29-7c72-7b31-8d43-9ee5837f28c1",
  "turn_id": "1c218e55-666e-4775-bd54-f67e08284517",
  "item_id": "17",
  "type": "assistant_message",
  "state": "streaming",
  "revision": 2,
  "order": 105,
  "created_at": 1798329600000,
  "updated_at": 1798329601000,
  "content": {"format": "markdown", "text": "我先来"}
}
```

## 4. Codex 到结构化记录的映射

| 来源 | Runtime 处理 |
| --- | --- |
| Runtime 受理输入 | 固定轮次和配置，创建 `user_message`，与原生回显去重 |
| `turn/started` | 关联原生轮次，更新执行状态 |
| `item/started` | 记录原生 Item 归属，创建业务 Item。若首个增量先到则按相同标识补建 |
| `item/agentMessage/delta` | 只合并同一轮、同一 Item 的相邻文本。不跨工具或生命周期边界 |
| `item/completed` | 用可用的完整最终内容核对累积文本。发生差异时用 `item_upsert` 完整纠正，再标记完成 |
| `turn/plan/updated`、工具及文件通知 | 按能力生成 `plan / tool_call / command_execution / file_change / web_search`，详情按权限读取 |
| `thread/tokenUsage/updated` | 保留 `scope`，区分线程累计和单轮统计 |
| `turn/completed` 或进程退出 | 收尾未完成的 Item，写入唯一轮次终态，发布状态和完成事件 |

预留 `reasoning_summary / image / attachment / approval_request / user_input_request / context_compaction / system_message / error / unknown`。仅展示提供方明确允许展示的摘要。不得保存或透传隐藏推理、凭据、未经筛选的原生帧及敏感工具参数。

## 5. 存储与恢复

1. ProjectService 继续作为 `projects.db` 项目和会话元数据的唯一写入口。维持同一会话单写入者和单活跃轮次。
2. 业务事件先追加到项目 JSONL。新事件保留稳定 Item 标识、内容变化、轮次及顺序。既有 V1 读者需要的内容由兼容层生成。
3. 按 `seq` 更新可重建的 Turn、Item 索引和快照，成功后发布对应同步位置。建议使用会话内唯一索引 `turn_no`、`turn_id`、`item_id` 和按 `order` 排序的索引，无需全局扫描。具体数据库布局留待实施。
4. 索引记录已应用的日志位置，崩溃后从该位置继续回放。日志发生替换或截断时使旧同步游标失效。配置、标题等元数据变化需另有版本标识，不能只依赖正文 `seq`。
5. 旧事件缺少原生 Item 边界时，按同轮连续文本和工具边界生成稳定的兼容记录，注明来源。原始信息无法恢复时不虚构工具详情或原生 ID。
