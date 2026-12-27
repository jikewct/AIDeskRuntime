# AIService 设计与使用

Runtime 支持 Codex 和 Claude Code 的文本对话、增量输出、历史回看、取消与重启续聊。调用方选定设备和项目会话后，所有操作都在项目所在设备的 Runtime Host 执行。普通文件夹即可使用，无需 Git。

## 1. 服务边界

沿用 [ProjectService](project-service.md) 的十个管理接口和 [Runtime IPC](../apps/aidesk-runtime/IPC.md) 的 JSON v1。用户在大厅点“新建会话”时只创建本地记录。首次发送消息时才选择提供方并启动进程，打开历史记录无需安装或登录对应 CLI。

| 模块 | 负责 | 持有的状态 |
| --- | --- | --- |
| ProjectService | 项目和会话增删查改、路径与归属校验、隐藏和恢复、更新活动顺序 | 现有 `projects.db`，继续作为元数据唯一写入口 |
| AIService | 受理消息、调度执行、读取事件、取消、恢复、协调移除 | 活跃轮次、取消句柄、每个会话的写入锁 |
| 会话文件读写模块 | 追加和分页读取统一格式的事件，处理尾行损坏 | 项目下 `.ai/sessions/<session_id>.jsonl` |
| Codex / Claude Code 适配器 | 启停进程、识别原生会话 ID、转换事件和错误、执行权限策略 | 提供方自身的登录状态和原生会话由各自 CLI 管理 |
| RuntimeApi / rc | 解析请求、校验目标和授权、转发允许的操作 | 复用 Host 身份和连接，不长期保存远程正文 |

**一个项目有多个会话，一个会话绑定一个提供方，一个会话同时最多执行一轮。** 例如同一目录可同时有“Codex 排查问题”和“Claude Code 审查代码”两个会话。切换提供方时新建会话。首版不做跨提供方上下文转换。

## 2. 调用方式

使用 `client.ai(device_code)`，与 `client.projects(device_code)` 保持一致。两者共享设备选择和 `expect_endpoint` 校验逻辑。下方的 Rust 示例，复用已有的 `create_session`。

```rust
let target = None; // 远程时改为 Some("0123456789")
let projects = client.projects(target);
let ai = client.ai(target);

let project = projects.open(path).await?;
let session = projects.create_session(&project.id, Some("检查启动流程")).await?;
let chat = ai.session(&project.id, &session.id);

let turn = chat.send("项目从哪里启动？", SendOptions::new(Provider::Codex)).await?;
let mut cursor = 0;
loop {
    let page = chat.events(cursor, 1_000).await?;
    render(&page.events);
    cursor = page.next_seq;
    if page.finished(&turn.turn_id) { break; }
}

// 续聊自动使用原提供方和原生会话
let next = chat.send("再看看退出流程", SendOptions::default()).await?;
chat.cancel(&next.turn_id).await?;
```

`session()` 只在客户端绑定两个 ID，不产生请求。改用 Claude Code 时首次发送指定 `Provider::ClaudeCode`。从历史恢复时可先调用 `status()` 获取提供方和活跃轮次，按需读取事件。无需手动连接、指定工作目录或传递原生会话 ID。

### 五个 IPC 方法

表中“会话”代表 `project_id` 和 `session_id` 两个字符串字段。全部方法支持可选的 `device_code` 和远程身份校验字段 `expected_endpoint_id`。请求 ID 仅用于 IPC 应答匹配。

| Rust 接口 | JSON 方法 | 业务参数 | 成功返回 |
| --- | --- | --- | --- |
| `ai.providers()` | `ai.providers` | 无 | 提供方列表，每项含 `provider, installed, version?, auth_state, capabilities` |
| `chat.send(text, options)` | `ai.send` | 会话、`text, turn_id, provider?, model?` | `{turn_id, provider, state}`，受理后立即返回 |
| `chat.events(after_seq, wait_ms)` | `ai.events` | 会话、`after_seq?, wait_ms?, limit?` | `{events, next_seq, has_more}` |
| `chat.status()` | `ai.status` | 会话 | `{provider?, active_turn_id?, last_turn_id?, state, last_seq, error_code?}` |
| `chat.cancel(turn_id)` | `ai.cancel` | 会话、`turn_id` | `{turn_id, provider, state}`，重复取消同一轮安全 |

- `provider` 取 `codex` 或 `claude_code`。未绑定时必填，已绑定时允许省略，传入不同值返回 `provider_mismatch`。`model` 默认沿用提供方配置，显式指定时按适配器能力校验，禁止透传任意命令行参数。
- `turn_id` 是客户端为每次发送生成的 UUID，Rust 和 CLI 在发出请求前生成并保留该值，也允许调用方显式传入。相同会话和轮次重复提交同一内容返回原状态，内容或显式选项冲突返回 `conflict`。网络超时先查状态和事件，不能换新 ID 自动重发。
- `after_seq` 默认 0，返回严格大于该序号的事件。`limit` 默认 100、上限 500，`wait_ms` 默认 0、上限 5000。无新事件时可短暂等待，空页保持游标。按序号和响应字节数双重分页，沿用 64 KiB 请求和 4 MiB 响应上限。
- `finished(turn_id)` 是客户端辅助判断，在读到该轮的终态事件时为真。断线重连继续使用已消费的游标，客户端按会话和 `seq` 去重。查看历史只需 `wait_ms=0`，实时输出由客户端封装循环读取。
- `providers` 在目标 Host 上探测可执行文件和版本，不触发登录或付费请求。无法可靠判断登录时返回 `unknown`。CLI 缺失只影响对应提供方。

示例为同一台远程设备上的一次 Claude Code 请求和增量读取，响应省略了部分事件。

```jsonl
{"version":1,"id":"a1","method":"ai.send","params":{"device_code":"0123456789","project_id":"p1","session_id":"s1","turn_id":"1c218e55-666e-4775-bd54-f67e08284517","provider":"claude_code","text":"项目从哪里启动？"}}
{"version":1,"id":"a1","result":{"turn_id":"1c218e55-666e-4775-bd54-f67e08284517","provider":"claude_code","state":"starting"}}
{"version":1,"id":"a2","method":"ai.events","params":{"device_code":"0123456789","project_id":"p1","session_id":"s1","after_seq":2,"wait_ms":1000}}
{"version":1,"id":"a2","result":{"events":[{"v":1,"seq":3,"turn_id":"1c218e55-666e-4775-bd54-f67e08284517","type":"assistant.delta","text":"入口位于 src/main.rs","ts":1798000000}],"next_seq":3,"has_more":false}}
```

## 3. 一次发送的完整流程

```mermaid
sequenceDiagram
    participant UI as CLI / 大厅
    participant H as 本机 RuntimeApi
    participant A as 项目所在 Host 的 AIService
    participant P as ProjectService
    participant C as Codex / Claude Code
    UI->>H: ai.send
    H->>A: 本机直接调用，远程核验设备和授权后转发
    A->>P: 校验项目、会话、目录并取得执行占用
    A->>A: 去重并持久化 turn.accepted
    A-->>H: turn_id, starting
    H-->>UI: 已受理
    A->>C: 在项目目录启动或恢复会话
    C-->>A: 原生会话 ID
    A->>P: 绑定 provider 和 resume_id
    loop 直到本轮结束
        C-->>A: 文本或工具事件
        A->>A: 规范化、追加 JSONL、通知等待者
        UI->>H: ai.events(after_seq)
        H->>A: 按游标读取
        A-->>H: 事件页
        H-->>UI: 事件页
    end
    A->>P: 更新活动时间和顺序，释放占用
```

1. 先校验设备身份、授权、项目可见性和会话归属。对历史轮次先做幂等检查，再申请执行占用。未受理的参数、权限、安装和目录错误直接返回，不写用户消息。
2. 在 ProjectService 内增加私有的 `acquire_session`、`bind_provider`、`touch_session`。获取占用与隐藏操作使用同一同步机制，运行时移除项目或会话返回 `busy`。占用句柄随任务退出释放，等待 CLI、网络和长轮询期间不持有 SQLite 锁。
3. 由 Host 持有后台任务。首次发送先固定提供方，收到原生会话 ID 后立即保存。若启动失败且尚无原生上下文，允许同一提供方明确重试。之前已产生上下文但恢复信息缺失时返回 `resume_unavailable`，禁止静默开启新会话。
4. 不同会话可并发，同一会话新轮次遇到执行中返回 `busy`。每个 Host 最多同时运行四个 AI 轮次，达到上限直接返回 `busy`。未来开放写文件能力时，同一项目的写操作需要额外互斥。
5. 控制端断线或关闭窗口后任务继续。Host 停止时停止受理、取消活跃轮次、等待子进程退出并写入终态。崩溃重启后，首次访问会话时将缺少终态的轮次标记为 `interrupted`，不重放提示词。取消必须匹配具体轮次，迟到的请求不得中断下一轮。

状态由最近一轮推导，未发送过为 `idle`。正常路径为 `starting → running → completed`，取消经过 `cancelling → cancelled`，其他终态为 `failed` 和 `interrupted`。每轮只写一个终态，取消与正常完成竞态由同一会话写入者裁决。

## 4. 两个提供方如何接入

使用目标设备已经安装并登录的官方 CLI，Rust 直接管理子进程。每个活跃轮次按需启动一个进程，结束后释放。先验证原生恢复可靠性，再考虑空闲进程复用。

| 环节 | Codex | Claude Code |
| --- | --- | --- |
| 入口 | `codex app-server --listen stdio://`，按行收发 JSON-RPC | `claude -p --output-format stream-json --verbose --include-partial-messages`，文本由 stdin 传入 |
| 首轮 | 完成 `initialize` 和 `initialized` 握手，调用 `thread/start`，保存返回的 `thread.id`，再调用 `turn/start` | 使用新 UUID 作为 `--session-id`，从结构化输出核对 `session_id` 后保存 |
| 续聊 | `thread/resume` 指定已保存的 thread ID，核对身份后 `turn/start` | `--resume <session_id>`，校验输出的会话 ID |
| 增量 | `item/agentMessage/delta`，按 item 区分消息 | 解析 `stream_event` 的文本增量，过滤子代理和内部思考内容 |
| 完成 | 依据 `turn/completed` 的状态判定，协议错误或提前退出单独处理 | 核对 `result`、错误标志和退出码，完整消息与增量去重 |
| 取消 | 发送 `turn/interrupt`，使用原生 thread 和 turn ID | 请求本轮进程退出并等待，超时回收进程树 |
| 权限 | 首版只读沙箱，禁止自动提权，拒绝未支持的审批请求 | 限制可用工具并使用 `dontAsk` 拒绝未授权操作，单独限制设置来源、hooks 和 MCP |

**三种 ID 分开使用。** `session_id` 是 Runtime 会话主键，`resume_id` 保存原生 thread ID 或 Claude 会话 UUID，`turn_id` 是 Runtime 单次发送的标识。原生轮次 ID 只在适配器内用于事件匹配和取消。禁止使用“最近一次会话”恢复，避免同目录内多个会话串线。

两个适配器实现相同的内部约定，提供 `probe()` 和 `run()`。适配器负责原生协议，AIService 统一处理事件落盘、取消和错误。进程统一设置项目根目录为 cwd，使用可信可执行路径和参数数组，提示词通过 stdin 传入。逐行读取 stdout，丢弃 stderr。单帧最多 4 MiB，单轮执行上限 30 分钟。Windows 直接调用原生 exe 并使用 Job Object，Unix 使用进程组，避免取消后遗留工具进程。

## 5. 存储、回放与数据边界

复用现有 [SQLite 表](../apps/aidesk-runtime/src/project_service/schema.sql)，首版无需新增消息表或修改公开的 `AiSession`。状态与历史从项目文件恢复，内存只缓存活跃轮次、末尾序号和稀疏文件偏移。大量历史按偏移分段读取，避免每次轮询扫描整个文件。

| 保存位置 | 内容 |
| --- | --- |
| `projects.db / ai_sessions` | 现有 ID、标题、活动时间、排序、隐藏标记、`provider`、`resume_id` |
| `<项目>/.ai/sessions/<session_id>.jsonl` | Runtime 对话正文和可回放事件，一行一个 JSON 对象 |
| 提供方原生存储 | 官方 CLI 维护的上下文、工具状态及登录信息，沿用执行用户环境 |
| Host 内存 | 活跃进程、等待者、取消句柄、原生轮次 ID，退出后清理 |

事件共同字段为 `v, seq, ts, turn_id, type`。文件内 `seq` 按会话递增。事件如下。

| 事件 | 附加内容 |
| --- | --- |
| `turn.accepted` | 用户文本、提供方、模型选择，兼作该轮幂等记录 |
| `turn.started` | 实际模型（若可取得） |
| `assistant.delta` | 合并后的短文本片段，最多等待 24 毫秒合并相邻片段 |
| `tool.started` / `tool.finished` | 工具名称和开始或结束标记，避免记录原始参数和敏感输出 |
| `turn.completed` | 可用时记录用量。`usage.scope` 为 `thread` 时表示 Codex 线程累计，为 `turn` 时表示 Claude Code 本轮，正文不重复写入 |
| `turn.failed` / `turn.cancelled` / `turn.interrupted` | 稳定错误码或结束原因，保留已生成内容 |

- 单会话单写入者，短时间合并文本增量，先写文件再发布游标。受理和终态落盘后同步文件，完成后再更新 SQLite 活动顺序。若 SQLite 活动顺序更新失败，正文和终态仍以已落盘的事件为准。
- 只根据数据库取得规范根目录和经过校验的会话 ID。拒绝路径穿越、重解析点和符号链接逃逸。文件内容按不可信输入处理，禁止从正文读取执行权限、恢复标识或命令。仅尾行未写完时保留损坏片段并修复，中间损坏返回 `transcript_error`。
- 旧版迁移的空会话可在首次发送时创建文件。已有原生绑定但缺少正文时明确提示历史缺失，不凭空补写。不得将登录凭据、完整原生协议、隐藏推理或 stderr 原文写入 JSONL 或普通日志。
- **回看与原生续聊有不同的依赖。** 备份 SQLite 和项目 `.ai` 可保留 Runtime 历史。原生续聊还依赖目标设备上该提供方的会话数据和原账号。复制项目目录到另一台设备不会自动恢复原生上下文。项目共享或提交源码前需注意 `.ai` 中可能包含私密对话。

## 6. 本地、远程和授权

现有 [本机 IPC](../apps/aidesk-runtime/src/ipc.rs) 和 [rc 项目通道](../crates/aidesk-rc/src/project.rs) 每条请求只有一次响应。首版通过短轮询或最多五秒的长轮询获取增量。长轮询仅等待新事件，不能阻塞取消、设备心跳或其他请求。

- 本机通过已认证的 Runtime IPC 调用。远程由本机 Host 核验设备码、目标 endpoint 和账号访问权限，目标 Host 再核验调用方身份。远程代码、原生 CLI、凭据和正文文件均留在目标设备，界面只接收授权返回的事件。
- 开发期同账号已绑定设备自动获得全部 AI 权限，包括对话正文、发送和取消。对其他设备，现有 `--allow-projects` 只允许管理元数据。另提供本次 Host 有效的 `--allow-ai <控制端endpoint_id>`，要求同时拥有项目授权，额外允许查看对话、发送和取消。首版范围覆盖目标 Host 下全部项目，启动帮助必须明确告知。未授权时连历史正文也不可读取。
- 当前 rc 节点仅注册一个应用处理器。现有处理器区分项目与 AI 请求，保留旧项目报文格式，为 AI 增加带版本的明确操作白名单和错误响应。旧对端不支持时返回 `unsupported_version` 或可识别的能力缺失提示。拒绝嵌套路由、任意 IPC、外部 cwd、可执行路径、环境变量及原生恢复 ID。
- 首版面向只读问答和代码审查。工具白名单不等于操作系统沙箱。远程启用前须验证工作区外读取、写入、命令执行、项目 hooks 和外部工具的隔离。目标机须显式配置 `AIDESK_REMOTE_CODEX_BIN` 或 `AIDESK_REMOTE_CLAUDE_BIN` 指向可信的隔离启动程序。未配置则返回 `forbidden`。启动程序的隔离能力由部署方保证，详见 [Runtime 远程访问](../apps/aidesk-runtime/README.md#远程访问)。编辑文件、运行命令以及逐次交互审批后续单独设计，禁止自动接受全部权限请求。

### 错误与处理

| 错误码 | 调用方处理 |
| --- | --- |
| `not_found` / `path_unavailable` | 检查项目可见性、会话归属及目标目录 |
| `provider_unavailable` / `provider_auth_required` | 在目标设备安装、升级或登录官方 CLI |
| `provider_mismatch` / `resume_unavailable` | 选择原提供方或显式新建会话，保留历史 |
| `busy` / `conflict` | 查看当前轮次或核对重复请求内容 |
| `forbidden` / `approval_required` | 检查远程授权或工具审批策略 |
| `network_error` | 重连后查询状态并从游标继续，避免重复执行 |
| `provider_error` / `transcript_error` / `project_store_error` | 区分 CLI、正文和 SQLite 故障，只返回脱敏诊断 |

受理前失败使用 IPC `error`。受理后失败产生终态事件，同时可通过 `ai.status` 查询。取消不会撤销已完成的外部操作。

## 7. 代码布局与实施顺序

实现在 `apps/aidesk-runtime/src/` 下。

```text
ai_client.rs              RuntimeClient::ai、会话句柄和事件读取
project_api.rs            项目与 AI 共用的设备寻址和授权
ai.rs                     CLI 命令
ai_service/
  mod.rs                  轮次调度、活动任务、取消与关停
  transcript.rs           项目内 JSONL 追加、游标和恢复
  provider.rs             提供方约定、事件类型和错误映射
  codex.rs                Codex App Server 适配
  claude_code.rs          Claude Code CLI 适配
```

| 阶段 | 验收标准 |
| --- | --- |
| 1. 本机服务和模拟提供方 | 保持现有十个项目方法不变。验证一会话一轮、同 ID 去重、增量读取、取消竞态、隐藏互斥、重启恢复和损坏尾行 |
| 2. 两个真实 CLI | 在非 Git 目录分别完成首问、续聊、重启后再问、取消、未登录和原生记录缺失测试。同一路径两个会话不串线 |
| 3. 远程和大厅 | 两台真实 Host 验证独立授权、身份变化、断线补读、旧版本、超限分页和目标设备落盘。大厅切换项目不停止正在执行的轮次 |

CLI 使用 `adrt ai [--device <设备码>] providers|send|events|status|cancel`。继续使用 `adrt project session` 管理会话。大厅新建后首次发送显示提供方选择器，绑定后展示原提供方。本机历史可离线查看，远程历史需目标设备在线，执行中显示停止按钮。

## 8. 依据与验证范围

- [OpenAI Codex App Server 官方协议](https://github.com/openai/codex/blob/main/codex-rs/app-server/README.md) 和 [Claude Code CLI 参数](https://code.claude.com/docs/en/cli-reference)。App Server 是实验性协议，提供方升级后需复测。
- Windows 下已用 Codex 0.180.0 和 Claude Code 2.1.358 连接本地模拟模型服务，检查首次发送、增量输出与原生续聊。未使用真实账号或付费推理。
- [AI 集成测试](../apps/aidesk-runtime/tests/ai_flow.rs) 用独立的模拟提供方进程验证两种协议、取消、去重、重启、文件修复及双 Host 转发。运行 `cargo test -p aidesk-runtime --test ai_flow --locked`。
