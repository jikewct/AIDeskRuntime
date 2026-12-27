# Streaming RPC V2 同步协议草案

[接口清单](api.md) · [资源与消息](data-model.md) · [当前 V1 帧规范](../../apps/aidesk-runtime/IPC.md)

## 1. 连接和协商

保留本地回环 TCP、32 字节认证 token、4 字节大端长度前缀和 UTF-8 JSON。请求上限 64 KiB，服务端单帧上限 4 MiB。远程由本机 Host 经 QUIC 转发，目标 Host 在请求和推送时复核授权。Electron 主进程按设备维护连接。

外层 Runtime IPC 仍使用 `version: 1`。只有在目标声明支持 V2 后才请求 `protocol: 2`。以下每行各为一帧。

```jsonl
{"version":1,"id":"open","method":"ai.connect","params":{"protocol":2,"capabilities":{"snapshot":1,"batch":1,"reset":1,"text_append":1}}}
{"type":"response","id":"open","result":{"protocol":2,"capabilities":{"snapshot":1,"batch":1,"reset":1,"text_append":1}}}
{"type":"request","id":"r1","method":"ai.subscribe.session","params":{"session_id":"01941f29-7c72-7b31-8d43-9ee5837f28c1","initial_limit":50}}
{"type":"response","id":"r1","result":{"subscription_id":"s1","stream_version":2,"mode":"snapshot"}}
```

- 远程握手在 `params` 中增加 `device_code` 和可选的 `expected_endpoint_id`。客户端应记录返回的目标身份，重连后核对。
- V2 会话同步要求 `snapshot / batch / reset`。`text_append` 可选，未协商时用完整 Item。订阅级能力只能缩小握手结果。
- 请求使用独立 `id`。订阅确认先于该订阅的第一条推送。其他请求和推送可交错，客户端不得假设发送响应总是早于对应事件。
- 不支持 V2 时可重新建立 V1 连接，沿用 `ai.subscribe` 和 `after_seq`。V1 调用需要原有的两个 ID，可从项目会话列表取得。权限拒绝、身份不符不触发版本降级。

## 2. 打开会话

两种打开方式共用同一套 `Item` 数据。

- 直接订阅，省略 `cursor`。服务端返回 `mode=snapshot`，先推送最近一页快照，再推送该位置之后的变化。
- 先调用 `ai.history.snapshot` 或 `ai.history.list` 的 `tail`，然后用 `sync_cursor` 订阅。服务端可以返回 `mode=resume` 并从该位置补发。历史翻页的 `before_cursor` 不能替代同步游标。

服务端在同一会话锁下记录快照边界并注册变更通知，释放锁后按该边界生成内容。捕获边界到完成发送之间产生的更新必须可补读。网络写入期间不持有会话锁。

```json
{
  "type": "event",
  "subscription_id": "s1",
  "kind": "snapshot",
  "cursor": "c100",
  "data": {
    "session": {
      "session_id": "01941f29-7c72-7b31-8d43-9ee5837f28c1",
      "project_id": "01941f29-7c72-7b31-8d43-9ee5837f28c2",
      "title": "分析项目",
      "provider": "codex",
      "config": {"model": null, "reasoning_effort": "high"},
      "state": "running",
      "active_turn_id": "1c218e55-666e-4775-bd54-f67e08284517",
      "last_seq": 105,
      "created_at": 1798329600000,
      "updated_at": 1798329601000
    },
    "items": [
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
    ],
    "has_before": true,
    "before_cursor": "p17",
    "current_requests": [],
    "sync_cursor": "c100"
  }
}
```

## 3. 应用增量

```json
{
  "type": "event",
  "subscription_id": "s1",
  "kind": "batch",
  "from_cursor": "c100",
  "cursor": "c101",
  "data": {
    "changes": [
      {"op":"text_append","item_id":"17","base_revision":2,"revision":3,"from":3,"text":"分析一下"},
      {"op":"item_update","item_id":"17","base_revision":3,"revision":4,"fields":{"state":"completed"}}
    ]
  }
}
```

| 操作 | 载荷及处理 |
| --- | --- |
| `item_upsert` | `item` 完整对象，按 `item_id` 建立或替换。不得覆盖更高版本 |
| `text_append` | 目标为 `content.text`。`from` 使用 UTF-16 代码单元数，例如 `A😀` 长度为 3。要求本地版本等于 `base_revision` 且长度等于 `from` |
| `item_update` | `item_id, base_revision, revision, fields`。只更新列出的字段，缺省字段保留 |
| `item_remove` | `item_id, revision`。保留删除版本，避免旧分页结果重新插入 |
| `turn_update`、`session_update` | 对应资源 ID 和 `fields`，更新轮次、标题、状态或配置 |
| `usage_update`、`request_update` | 对应轮次的用量对象或交互请求对象 |

1. 同一订阅内按顺序交付。游标是不透明值，只比较相等性。收到已应用批次可忽略。新批次的 `from_cursor` 必须等于最后已提交位置。
2. 按顺序应用整个 `changes`，完成后再提交新游标。若单个 Item 缺失、版本或偏移不匹配，暂停该批并通过 `ai.item.get` 修复，跳过已覆盖的旧版本。无法确认一致性时重新请求快照。
3. 服务端仅在订阅者具备基础文本时发送追加操作。首次出现、超出快照范围或最终文本与增量不一致时下发完整 Item。
4. 多轮历史和实时结果按 `item_id` 去重、`revision` 取新、`order` 排列。翻页不推进同步游标。未知且可能改变状态的操作不能静默跳过，应重新协商或重建状态。

## 4. 状态、完成和审批

`ai.subscribe.status` 首帧为 `kind=snapshot`，`data.sessions` 为可见的 `SessionStatus[]`。后续 `kind=status` 用 `upserts` 和 `removed_session_ids` 更新列表。被隐藏、移出筛选范围的会话必须从列表移除。重新连接时重新取得状态快照。

```jsonl
{"type":"request","id":"r2","method":"ai.subscribe.status","params":{"scope":"all","include_idle":false}}
{"type":"response","id":"r2","result":{"subscription_id":"s2","stream_version":2,"mode":"snapshot"}}
{"type":"event","subscription_id":"s2","kind":"snapshot","data":{"sessions":[]}}
```

完成订阅使用 `kind=completion`，包含 `session_id, turn_id, state, error_code`。交互订阅使用 `kind=request`，只返回有权处理的请求。独立通知流不替代会话历史，重连后通过状态和待处理请求列表核对。

## 5. 恢复、关闭与错误

- 游标过期、日志重建或同步代际变更时，服务端发送 `kind=reset`，携带新 `cursor` 和 `data: {reason, snapshot}`。客户端以快照替换旧内容，清除旧分页游标。会话不存在或权限丢失时结束订阅，不发送快照。
- 客户端每 15 秒发送 `ping`，服务端回应 `pong`。连续 45 秒未收到完整帧可关闭连接。断开后建议按 1 至 30 秒指数退避，重新发现本机 Host、验证目标身份，以最后已提交的游标建立新订阅。丢弃旧连接迟到的帧。
- 每个订阅独立维护消费位置。队列按帧数和总字节数设限。慢订阅者可断开并补读，不能阻塞其他订阅或 AI 执行。超出帧限制时拆分批次、缩小页或使用分段内容接口，禁止静默截断。
- 取消订阅只释放对应资源。连接关闭时释放全部订阅，目标 Host 已受理的轮次继续执行。停止任务必须显式调用 `ai.turn.cancel`。
- 受理前错误通过 `response.error` 返回。受理后执行错误写入轮次终态。订阅异常使用 `kind=error`，终止时发送 `kind=end`，连接中断时允许缺少结束帧。

```jsonl
{"type":"request","id":"r3","method":"ai.unsubscribe","params":{"subscription_id":"s1"}}
{"type":"response","id":"r3","result":{"unsubscribed":true}}
{"type":"response","id":"r4","error":{"code":"busy","message":"会话已有活跃轮次","retryable":true}}
```

| 错误码 | 建议处理 |
| --- | --- |
| `unsupported_version / unsupported_method` | 检查版本和能力，必要时使用兼容路径 |
| `invalid_params / invalid_cursor` | 修正参数或重取对应分页，不能跨会话复用游标 |
| `forbidden / not_found` | 停止访问，清理对应订阅，避免泄露未授权资源信息 |
| `conflict / provider_mismatch` | 核对设备身份、幂等输入或会话绑定 |
| `busy / network_error` | 先查询状态。发送结果未知时仅可携带原 `turn_id` 和原始输入重试 |
| `provider_unavailable / provider_auth_required / resume_unavailable` | 检查目标机安装、账号与原生记录，不静默创建新上下文 |
| `provider_error / transcript_error / project_store_error` | 分别处理执行、日志与元数据错误，仅返回脱敏信息 |
| `response_too_large` | 缩小请求范围或分段获取 |

`retryable` 只表示故障可能暂时存在。自动重连只恢复订阅，不自动重发创建、发送、审批或删除操作。
