# ProjectService 设计

一个项目对应一台设备上的一个已有目录，可以包含多个 AI 会话。目录所在设备的 Host 负责保存项目和会话，调用方只在选择设备时区分本地与远程。

参考 Orca 的 [ExecutionHost](https://github.com/stablyai/orca/blob/3562ccb22d2cfad45875dd8203def824a47a4a8a/src/shared/execution-host/execution-host.ts) 将执行位置与业务对象分开。首版只支持本机和其他 Runtime 设备，普通文件夹即可作为项目。直接使用所选目录，不向上查找仓库，不初始化 Git，不引入分支、worktree 或额外的工作区层级。

## 打开项目与继续会话

```mermaid
flowchart TD
    A[CLI / Lobby / UI] --> B[RuntimeClient 通过本机 JSON IPC 请求 Host]
    B --> C{指定远程设备码？}
    C -->|否| D[本机 ProjectService]
    C -->|是| E[查询设备并核对 endpoint_id]
    E --> F[通过 rc 请求目标 Host 授权]
    F -->|允许| G[目标机 ProjectService]
    D --> H[在目录所在设备校验路径并打开或复用项目]
    G --> H
    H --> I[按 project_id 列出 AI 会话]
    I --> J{用户选择}
    J -->|新建| K[创建会话记录]
    J -->|继续| L[读取原会话记录]
    K --> M[AI 执行时从项目取得 cwd]
    L --> M
```

沿用 [RuntimeClient](../apps/aidesk-runtime/src/runtime_client.rs) 和 [RemoteService](../apps/aidesk-runtime/src/remote_service.rs) 的调用方式。使用 `client.projects(device_code: Option<&str>)`，返回轻量的 `ProjectClient`。构造时只记录目标，每次调用经同一 Host 处理。下面两个调用展示相同的业务流程。

```rust
async fn open_project(client: &RuntimeClient, device_code: Option<&str>, path: &str)
    -> Result<Vec<AiSession>>
{
    let projects = client.projects(device_code);
    let project = projects.open(path).await?;
    projects.list_sessions(&project.id).await
}

let local = open_project(&client, None, r"E:\work\demo").await?;
let remote = open_project(&client, Some("0123456789"), "/srv/demo").await?;
```

打开项目只登记目录。选择项目、切换设备和关闭标签页均由客户端管理。两个窗口可以同时查看不同项目，Host 不保存全局的“当前项目”。打开项目不会创建空会话，也不会启动 AI。

## 接口与业务流程

沿用 [Runtime IPC](../apps/aidesk-runtime/IPC.md) 的 JSON v1、请求 ID、严格参数校验及 `result` / `error`。表中省略 Rust 外层 `Result`。所有方法均可在 `params` 中附加字符串 `device_code`，由 `ProjectClient` 自动填入。省略表示本机，空串或非法设备码报错。

| Rust 方法 | JSON 方法 | 业务参数 | 成功返回 | 处理流程 |
| --- | --- | --- | --- | --- |
| `open` | `project.open` | `path` | `Project` | 目录首次打开时登记并取末级目录名，重复打开复用原 ID 和自定义名称 |
| `list` | `project.list` | 无 | `Vec<Project>` | 返回所选设备的项目，最近打开的排在前面 |
| `get` | `project.get` | `project_id` | `Project` | 按 ID 恢复项目详情 |
| `rename` | `project.rename` | `project_id, name` | `Project` | 只修改显示名 |
| `remove` | `project.remove` | `project_id` | `()` | 从列表隐藏项目，保留目录和会话，再次打开时恢复 |
| `create_session` | `project.session.create` | `project_id, title?` | `AiSession` | 新建独立会话，默认标题为“新会话” |
| `list_sessions` | `project.session.list` | `project_id` | `Vec<AiSession>` | 按最近活动时间倒序返回会话摘要 |
| `get_session` | `project.session.get` | `project_id, session_id` | `AiSession` | 检查归属并读取指定会话 |
| `rename_session` | `project.session.rename` | `project_id, session_id, title` | `AiSession` | 更新标题，保留 AI 上下文 |
| `remove_session` | `project.session.remove` | `project_id, session_id` | `()` | 隐藏会话，不清除 AI 提供方的历史 |

例如在 Windows 控制端打开 Linux 设备上的项目，再列出会话。下例每行是一条独立的请求或响应，ID 为示意值。

```jsonl
{"version":1,"id":"p1","method":"project.open","params":{"device_code":"0123456789","path":"/srv/demo"}}
{"version":1,"id":"p1","result":{"id":"prj_1","name":"demo","path":"/srv/demo","last_opened_at":1798000000}}
{"version":1,"id":"s1","method":"project.session.list","params":{"device_code":"0123456789","project_id":"prj_1"}}
{"version":1,"id":"s1","result":[{"id":"ses_1","project_id":"prj_1","title":"检查启动流程","updated_at":1797900000,"model":null,"reasoning_effort":null}]}
```

本机调用只需省略 `device_code` 并传本机路径。CLI 可统一使用 `adrt project [--device <设备码>] open <路径>` 和 `adrt project [--device <设备码>] session list <项目ID>`。CLI 与大厅共用 Rust 方法，不直接读写项目文件。

## 状态归属与异常处理

| 数据 | 保存位置 | 生命周期 |
| --- | --- | --- |
| 项目 | 所在 Host 的 `<data-dir>/projects.db`，SQLite 表 `projects` | 保存 ID、名称、规范路径、最近打开时间、顺序和隐藏标记 |
| AI 会话索引 | 同一数据库的 `ai_sessions` 表，按 `project_id` 外键关联 | 保存 ID、标题、更新时间、顺序、隐藏标记及可空的提供方和恢复标识 |
| AI 会话正文 | `<项目目录>/.ai/sessions/<session_id>.jsonl` | 一个会话一个文件，创建时为空，后续由 AI 执行模块逐行追加消息。重命名、隐藏及恢复项目均保留文件 |
| 凭据和运行进程 | 目标设备的 AI 执行模块 | 不写入项目数据库或会话正文 |
| 当前选择 | 各客户端窗口 | 可记住 `endpoint_id + project_id + session_id`，重新连接时核对目标 |

首版以 Host 数据目录为隔离单位，和本机身份一样，退出账号不清除本地项目。本机可离线使用。远程数据只保存在目标机，账号服务器不保存路径或会话。设备码仅用于寻址，跨设备合并列表时用 `(endpoint_id, project_id)` 区分同名或同路径项目。

### 路径与持久化

- 路径按目标系统的绝对路径传递，控制端原样转发。由目标 Host 检查目录存在、可访问并解析符号链接，按目标文件系统的路径等价规则去重。ID 为首次登记时生成的稳定随机字符串。名称、路径和设备码均不充当 ID。
- Host 按需打开单个 SQLite 连接，在阻塞线程中串行操作。通过路径唯一约束和 UPSERT 复用项目，排序字段保证同一秒内的多次操作顺序稳定。[表结构](../apps/aidesk-runtime/src/project_service/schema.sql) 使用 `PRAGMA user_version` 管理版本。版本 2 为会话添加可空的 `model` 和 `reasoning_effort`，首次打开版本 1 的数据库时自动在事务内迁移。数据库损坏或版本过高时仅项目接口报错。
- 首次建表和导入旧版 `projects.json` 在同一事务内完成。保留原 ID、显示名、会话归属、隐藏状态和顺序，失败时回滚并允许修复后重试。成功后保留原文件，重启不会再次导入。旧索引没有聊天正文，导入无需访问各项目目录。
- 创建会话时先在事务内插入元数据，再以独占方式创建项目内的空 JSONL 文件，最后提交。文件创建失败会回滚元数据。数据库和文件系统无法共用事务，进程异常退出可能留下未登记的空文件。项目接口不读取正文，也不自动清理已有文件。
- 列表读取索引，避免逐个访问磁盘。目录失效时仍能查看索引和移除项目。打开、创建会话和实际执行前校验目录，失效返回新增错误码 `path_unavailable`，禁止回退到 Host 工作目录。目录移动后按新路径打开为新项目。
- 隐藏项目后按 ID 访问返回 `not_found`。会话隐藏、缺失或属于其他项目统一返回 `not_found`。运行中移除会话或其项目返回 `busy`。首版不提供永久删除。

### AI 会话衔接

提供方接入、消息回放和远程执行授权详见 [AIService 设计方案](ai-service.md)。[V2 资源定位草案](ai-service/data-model.md) 仅对新建项目和会话引入标准 UUID，保留旧 ID 和历史文件名。V2 在目标设备上由会话 ID 反查项目，以下描述的是现有 V1 行为。

发送消息、流式输出、取消和历史回放由 AIService 提供。该模块在目标 Host 上用两个 ID 获取项目目录及会话恢复信息，首次执行后将提供方和恢复标识写回原会话。继续时复用该标识，恢复失败明确报错，避免静默开启新对话。同一会话同一时间只接受一次执行。AI 会话与账号登录、远控连接、桌面会话分别管理。

### 远程路由与授权

现有 [IPC](../apps/aidesk-runtime/src/ipc.rs) 仅监听本机回环地址。[设备服务](device-service.md) 可查询设备，[远控链路](runtime-command-architecture.md) 提供对端连接和授权。跨 Host 的项目请求使用 [rc 项目通道](../crates/aidesk-rc/src/project.rs)。

1. 本机 Host 每次通过 DeviceService 查询设备码，确认账号有权访问并取得 `endpoint_id`。恢复已保存的选择时用 `expect_endpoint` 传入 `expected_endpoint_id`，若目标变化，停止调用并提示重新选择。
2. rc 通过 `aidesk/project/1` 协议协商项目请求与响应。目标 Host 校验对端身份和项目访问授权后才允许读取或修改，同账号已绑定设备自动获得全部项目、会话及 AI 权限。仅在线不授予权限。其他设备可由目标机在启动时通过 `host --allow-projects <控制端 endpoint_id>` 单独授予全部项目和会话摘要管理权限，Host 退出时失效。AI 执行另行授权。
3. 仅传递表内操作及业务参数，接收端拒绝携带路由字段的请求，直接调用本机 ProjectService，禁止二次转发。不暴露本机 IPC token，不拼接远程 shell 命令。
4. 授权拒绝返回 `forbidden`。连接失败或旧版对端无法协商项目协议时返回 `network_error`。不回退到本机，不把离线当作空列表。创建会话超时后先刷新列表，禁止自动重发。遵守 IPC 的 64 KiB 请求和 4 MiB 响应限制，列表超限返回 `response_too_large`，不截断。

## 代码入口与验收

- [RuntimeApi](../apps/aidesk-runtime/src/runtime_api.rs) 负责共用 JSON 协议。[ProjectClient](../apps/aidesk-runtime/src/project_client.rs) 对接 CLI 和大厅，[项目路由](../apps/aidesk-runtime/src/project_api.rs) 校验设备后交给本机服务或远端 Host。
- [ProjectService](../apps/aidesk-runtime/src/project_service/mod.rs) 负责索引读写、项目和会话的生命周期。[本机集成测试](../apps/aidesk-runtime/tests/projects.rs) 覆盖并发打开、重启恢复、跨项目隔离和损坏文件保护。
- [双 Host 测试](../apps/aidesk-runtime/tests/remote_flow.rs) 使用模拟账号目录和真实 rc 连接，验证目标身份、独立授权和两台设备的数据隔离。
- [AI 集成测试](../apps/aidesk-runtime/tests/ai_flow.rs) 验证原生会话恢复、运行中移除保护和取消。
