# AIService 对外接口

[总览](README.md) · [返回对象](data-model.md) · [订阅及恢复](streaming.md)

## 1. 方法清单

核心协议由两个服务方法和八个会话方法组成。`?` 表示可省略。除握手外，所有请求都在已选定目标设备的连接中发送。

| 方法 | 参数 | 返回 |
| --- | --- | --- |
| `ai.connect` | `device_code?, expected_endpoint_id?, features?` | 目标身份、可用方法、选择器、特性和限制 |
| `ai.models` | `model?, refresh?` | `ModelCatalog`，可按模型 ID 筛选 |
| `ai.session.create` | `project_id, title?, config?` | 新建的 `Session` |
| `ai.session.list` | `project_id?, state?, keyword?, limit?, before?, watch?` | 会话摘要页，可持续监听 |
| `ai.session.get` | `session_id` 加下表中的可选参数 | 会话快照、状态、轮次或消息，可持续监听当前会话 |
| `ai.session.update` | `session_id, patch` | 修改后的 `Session` |
| `ai.session.send` | `session_id, turn_id, input, options?` | 受理后的 `Turn` |
| `ai.session.cancel` | `session_id, turn_id` | 指定轮次的最新 `Turn` |
| `ai.session.unsubscribe` | `subscription_id` | `{unsubscribed}`，只作用于本连接 |
| `ai.session.remove` | `session_id` | `{removed}`，隐藏会话并保留记录 |

## 2. 一个 get 如何选择数据

最常用的调用只传 `session_id`。加一个定位字段即可缩小读取范围。服务端按**字段名和取值**判断，字段顺序无关。下表中的每行是一种合法组合，所有行都隐含必填的 `session_id`。

| 想读取的数据 | 定位参数 | 可附加参数 | `result.kind` | `result.data` |
| --- | --- | --- | --- | --- |
| 会话及最近消息 | 无 | `limit, watch, resume_cursor` | `snapshot` | `{session, items, page}` |
| 仅会话状态 | `view: "status"` | `watch` | `status` | `SessionStatus` |
| 轮次目录 | `view: "turns"` | `from_no, to_no, limit, before, after` | `turns` | `{turns, page}` |
| 一轮及其消息 | `turn_no` 或 `turn_id` | `limit, before, after` | `turn` | `{turn, items, page}` |
| 指定消息 | `item_id` | 无 | `item` | `Item` |
| 上一页或下一页消息 | `before` 或 `after`，无轮次定位字段 | `limit` | `items` | `{items, page}` |

- `turn_no` 是从 1 开始的会话内序号，`turn_id` 是发起这轮请求时的标识。二者只传一个。`item_id` 在会话内定位，无需附带轮次。
- `view` 只能是表中列出的值，不能与 `turn_no`、`turn_id` 或 `item_id` 同传。冲突、不认识的字段、错误类型及越界参数均返回 `invalid_params`，不按隐含优先级猜测。
- `from_no` 和 `to_no` 仅用于轮次目录，包含边界，均为正整数。上下界同时出现需满足 `from_no <= to_no`。
- `watch` 缺省为 `false`。只有快照、状态和会话列表允许 `watch: true`。上翻历史、检索指定轮次或单条消息只读一次，不改变窗口已有的订阅。
- `resume_cursor` 仅用于 `get` 的快照监听重连。可续传时首个响应为 `kind: "resumed"`，失效时为 `kind: "reset"`，详见 [订阅协议](streaming.md)。
- 分页默认 50 条，上限由握手给出。`before` 和 `after` 互斥，使用同一查询上次返回的分页游标。游标绑定目标、范围、排序和过滤条件。边界项不重复，实际返回条数还受帧大小限制。

### 常用请求

以下报文针对同一会话。每行都是独立请求，可在同一条连接上交错发送。

```jsonl
{"type":"request","id":"open","method":"ai.session.get","params":{"session_id":"01941f29-7c72-7b31-8d43-9ee5837f28c1","watch":true}}
{"type":"request","id":"round","method":"ai.session.get","params":{"session_id":"01941f29-7c72-7b31-8d43-9ee5837f28c1","turn_no":10}}
{"type":"request","id":"message","method":"ai.session.get","params":{"session_id":"01941f29-7c72-7b31-8d43-9ee5837f28c1","item_id":"17"}}
{"type":"request","id":"range","method":"ai.session.get","params":{"session_id":"01941f29-7c72-7b31-8d43-9ee5837f28c1","view":"turns","from_no":5,"to_no":10}}
{"type":"request","id":"older","method":"ai.session.get","params":{"session_id":"01941f29-7c72-7b31-8d43-9ee5837f28c1","before":"p17","limit":30}}
```

单条消息的响应示例。`kind` 由服务端明确返回，调用方可据此解析 `data`。

```json
{
  "type": "response",
  "id": "message",
  "result": {
    "kind": "item",
    "data": {
      "item_id": "17",
      "turn_id": "1c218e55-666e-4775-bd54-f67e08284517",
      "type": "assistant_message",
      "state": "completed",
      "order": 105,
      "revision": 4,
      "content": {"format": "markdown", "text": "我先来分析一下"}
    }
  }
}
```

### 参数冲突如何处理

| 参数组合（省略会话 ID） | 结果 |
| --- | --- |
| `turn_no=10, before="p10"` | 返回第 10 轮更早的消息，游标必须属于该轮 |
| `turn_no=10, item_id="17"` | `invalid_params`，不能同时指定两种定位条件 |
| `item_id="17", watch=true` | `invalid_params`，改用会话监听后按 Item 分发 |
| `view="turns", from_no=10, to_no=5` | `invalid_params`，区间顺序错误 |
| `before="p17", resume_cursor="c100"` | `invalid_params`，翻页和断线恢复不能混用 |
| 合法的 `turn_no` 在该会话中不存在 | `not_found`，禁止扩大范围搜索其他会话 |

## 3. 会话列表与项目树

`ai.session.list` 返回 `{kind:"sessions", data:{sessions, page}}`。`sessions` 是 `Session` 数组，不含对话正文。缺省查询当前目标设备的授权可见会话。按最近活动倒序，活动相同按 `session_id` 排序。`state` 指定一个运行状态，`keyword` 匹配标题。

```jsonl
{"type":"request","id":"sidebar","method":"ai.session.list","params":{"project_id":"01941f29-7c72-7b31-8d43-9ee5837f28c2","watch":true,"limit":30}}
{"type":"request","id":"running","method":"ai.session.list","params":{"state":"running","watch":true}}
```

`watch: true` 订阅匹配条件的首屏，不能同时传 `before`。首屏外的历史会话由单次列表请求分页获取。首屏变化时按 [列表更新规则](streaming.md) 处理。仅查看某会话状态时使用 `get` 加 `view: "status"`，无需下载正文。

## 4. 创建、更新和移除

- `create` 要求项目存在且可访问。目标 Host 生成会话 UUID，默认使用 Codex，第一次发送时才创建原生线程。
- `update.patch` 为非空对象，可同时修改 `title` 和 `config`。补丁按字段合并，省略字段保留，配置叶子字段显式传 `null` 清除。先校验整个补丁，全部有效后一次提交。运行中的轮次使用受理时的配置。
- `config` 支持 `model` 和 `reasoning_effort`。单轮 `options` 优先于会话配置，其余沿用 Codex 默认值。模型变化且未显式指定强度时，仅在新模型确认支持旧档位时继承。已知不支持的组合返回 `invalid_params`。
- `remove` 不删除项目和原生记录。活跃会话返回 `busy`。移除成功后，列表更新，已有正文订阅结束。

```jsonl
{"type":"request","id":"create","method":"ai.session.create","params":{"project_id":"01941f29-7c72-7b31-8d43-9ee5837f28c2","title":"项目结构"}}
{"type":"request","id":"edit","method":"ai.session.update","params":{"session_id":"01941f29-7c72-7b31-8d43-9ee5837f28c1","patch":{"title":"启动流程","config":{"reasoning_effort":"high"}}}}
```

## 5. 发送和取消

```jsonl
{"type":"request","id":"send","method":"ai.session.send","params":{"session_id":"01941f29-7c72-7b31-8d43-9ee5837f28c1","turn_id":"1c218e55-666e-4775-bd54-f67e08284517","input":[{"type":"text","text":"分析当前项目"}]}}
{"type":"request","id":"stop","method":"ai.session.cancel","params":{"session_id":"01941f29-7c72-7b31-8d43-9ee5837f28c1","turn_id":"1c218e55-666e-4775-bd54-f67e08284517"}}
```

`input` 是非空数组，首批仅接受非空文本块。客户端每次新发送生成独立的 `turn_id`。受理时分配 `turn_no`，返回值只表示轮次当前状态。每个会话同时最多执行一轮。

同一会话内，相同 `turn_id` 和相同原始输入及单轮选项返回原轮次，改动内容返回 `conflict`。先判断重试，再合并最新配置。发送响应丢失时可用 `get + turn_id` 核对。取消必须匹配目标轮次，重复取消已结束的轮次直接返回终态。取消订阅不会停止生成。

## 6. 可选扩展

以下仅保留业务需求，开放前另行明确字段、权限和错误语义。

| 需求 | 预期入口 |
| --- | --- |
| 全文检索、以某条消息为中心阅读、分段工具输出、用量统计 | 扩展 `get` 的查询选择器 |
| 置顶、归档、项目内过滤 | 扩展 `update.patch` 和 `list` 过滤条件 |
| 任务完成提醒、待审批列表 | 扩展会话或列表监听的事件类型，按权限过滤 |
| 用户审批、执行中补充指令、分支、重试、恢复隐藏记录 | 需要独立授权和幂等规则的写操作，不能由读取参数触发 |
| 图片与附件、上下文、技能、Codex 原生记录 | 引用受控资源。原生记录读取和接管执行分别授权 |
| 登录、账号切换、进程重启、永久删除 | 单独评审管理权限，不通过普通会话接口开放 |
