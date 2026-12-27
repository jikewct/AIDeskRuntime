# Runtime 简化方案

设计基线 `19e795c` · [目标架构图](orca-paste-1798259068256-98f67d2c-62bb-443d-961e-e31425de1485.png) · [现行 IPC](../IPC.md) · [DeviceService](../../../docs/device-service.md) · [桌面会话桥接](../../../docs/session-bridge.md)

**先启动 Host，再启动 Lobby。** 每个数据目录由一个 Host 持有设备身份、节点和后台任务。Lobby 和 AIDesk 只做用户界面，通过 RuntimeClient 访问 Host。关掉界面不影响设备在线。大厅不再自建节点。

**Viewer 由发起操作的用户侧程序管理。** 目标解析、路由和会话证明使用 Host IPC，打开窗口和接收窗口事件留在当前桌面。优先复用已有进程，沿用各平台现有的窗口实现。首版按用户常驻，只有确需未登录开机在线时才引入系统服务与用户会话代理。

**当前实现** 已完成手动启动和本轮步骤 1～7。运行 `adrt host` 后，用相同数据目录执行 `adrt status` 或 `adrt lobby`。主 UI 可通过 [RuntimeClient](../src/runtime_client.rs) 读取状态，通过 [RemoteService](../src/remote_service.rs) 按设备码执行命令、打开交互终端、传输文件、操作桌面和管理 Viewer。继续轮询，订阅按后续需求评估。[实施进度与验收](#steps) 列出各接口和验收项。

下文保留基线分析和后续设计。下文「现有」指已经能调用的线协议或功能，表格省略 `anyhow::Result` 外层，平台托管仍为后续设计。完整流程分为 [启动](#host)、[调用](#api)、[账号](#auth)、[设备](#device)、[心跳](#heartbeat)、[成员](#peers)、[远控](#remote)、[终端](#terminal)、[文件](#copy)、[桌面](#desktop)、[Viewer](#viewer)、[状态](#events) 和 [平台托管](#platform)。

## 第一阶段基线与改造方向

| 当前代码 | 具体问题 | 建议改法 |
| --- | --- | --- |
| [main.rs](../src/main.rs)、[lobby.rs](../src/lobby.rs)、原 `lobby/node.rs` | 两处组装 HTTP 客户端和凭据存储，大厅还要处理启动竞争 | 只允许 host 入口组装服务。大厅只连接，删除启动竞争与所有权分支 |
| [device_api.rs](../src/device_api.rs) | 513 行，既解析 JSON，又管理并发、共享会话、心跳状态和节点成员 | 将协议解析、响应和错误映射移到 `api.rs`。保留一个协调对象 `Devices`，直接调用 DeviceService |
| [runtime_client.rs](../src/runtime_client.rs)、[lobby/directory.rs](../src/lobby/directory.rs) | 调用方重复拼方法名、拆 JSON。大厅每 15 秒重新发现并查询，Host 另有 30 秒刷新 | RuntimeClient 提供具名方法，连接时校验身份，断线后重新发现。先保留轮询，事件就绪后再合并刷新 |
| [terminal.rs](../src/terminal.rs)、[command.rs](../src/command.rs)、[copy.rs](../src/copy.rs) | 终端模块还要识别文件、桌面、Viewer。复制路径解析两次，命令重复构造 IPC 回调 | 提取公共目标解析，复制参数只解析一次。将 CommandClient 合入 RuntimeClient，集中构造 NodeRequest |
| [desktop_bridge.rs](../src/desktop_bridge.rs)、[view.rs](../src/view.rs) | RuntimeDesktop 收到的会话通知目前只写 stderr | 先在 UI 进程内投递事件。仅在有跨进程观察需求时上报摘要 |
| [host.rs](../src/host.rs)、[heartbeat.rs](../src/heartbeat.rs) | Host 已有启动回滚和任务管理，缺少独立托管和节点异常恢复 | 扩展现有 Host。先完善停止与故障检测，再接入用户级托管 |

```mermaid
flowchart LR
    A[AIDesk 主 UI] --> C[RuntimeClient]
    B[CLI 与大厅] --> C
    C --> I[本机鉴权 IPC]
    subgraph H[常驻 Host]
        I -->|JSON v1| P[Runtime API]
        P --> D[Devices 协调]
        T[心跳与成员刷新] --> D
        D --> S[DeviceService]
        D -->|临时成员| R[RcService 与 Node]
        I -->|现有 rc 白名单| R
        P -.读取节点状态.-> R
    end
    S --> W[aidesk-server] --> M[(MySQL)]
    R <-->|QUIC| N[对端 Node]
    R <-.-> L[可选 Relay] <-.-> N
    B -->|本地打开| V[用户会话中的终端与 Viewer]
    A -->|本地打开| V
    V -->|节点请求| I
    V <-->|媒体和输入经 rc 直连或中继| N
```

**边界**：同一数据目录只允许一个 Host。UI 只接收业务结果和状态。账号服务不转发远控数据，Relay 不参与账号鉴权。上图表示调用关系，窗口、交互式终端和文件读写的位置见各节。

<a id="host"></a>
## 1. 启动与停止

开发环境按顺序执行 `adrt host`、`adrt lobby`，两个命令在不同进程运行。部署后由平台启动 Host，UI 仍只连接。就绪依据是本地 IPC 握手和节点可用，账号服务暂时离线不阻塞大厅。

```mermaid
flowchart TD
    subgraph H[第一步 独立 Host]
        A[手动或平台启动 host] --> B[加载身份和配置]
        B --> C[取得节点锁并启动 RcService]
        C -->|重复实例| D[报错退出且不改发现文件]
        C -->|成功| E[连接成员同步并启动 IPC]
        E -->|失败| F[回滚并释放节点]
        E -->|成功| G[启动心跳与成员刷新并就绪]
    end
    subgraph U[第二步 用户界面]
        J[启动 Lobby 或 AIDesk] --> K[发现 Host 并验证身份与版本]
        K -->|未就绪| L[提示先启动 Host]
        K -->|不匹配| M[报错并停止连接]
        K -->|成功| N[显示目录并接收节点状态]
        N --> O[关闭 UI 并释放自己的资源]
    end
    G -.提供 IPC.-> K
    G -->|收到外部停止信号| P[停止受理与调度]
    P --> Q[等待已接受写入完成并关闭节点]
```

| 建议接口 | 输入 | 成功输出 |
| --- | --- | --- |
| `identity` 命令 | `data_dir?: PathBuf` | `LocalDeviceInfo { endpoint_id, key_path }`，独立离线初始化 |
| `Host::start` | `service: DeviceService, allowed: &[String]` | `Host`，持有 IPC、节点与任务句柄 |
| `RuntimeClient::connect` | `data_dir?: Path` | 已校验的客户端，沿用 Host 的配置 |
| `lobby::run` | `runtime: &tokio::runtime::Runtime, client: RuntimeClient` | `()`，返回时只清理本地目录刷新、窗口和自有会话 |
| `request_stop()` → `runtime.stop` | 无 | 确认收到请求，Host 随后清理资源 |
| `Host::stop(self)` | Host 所有者调用 | `()`，释放本实例的发现文件和节点锁 |

**删掉的路径**：移除 `lobby::prepare` 的服务构造、`Lobby::new/attached` 双分支、`owned`、启动失败后二次附着和停止 Host 的逻辑。将 原 `lobby/node.rs` 剩余的 IPC 适配合回 [lobby.rs](../src/lobby.rs)。大厅仍需要主线程事件循环和目录刷新执行器。保留 rc 自身的大厅单实例锁。配置参数 `--server`、`--no-proxy` 只配置新 Host，大厅仅用 `--data-dir` 定位实例。同步更新 README、IPC.md 与 CLI 帮助。

**与现有 rc 对接**：[LobbyOptions](../../../third_party/remote-control/apps/remote-control/src/embedded.rs) 仍要求 `key, connect, shutdown`。首版从已验证客户端取得路径，`connect` 只返回 NodeRequest，`shutdown` 传入幂等空操作。不要为此修改 rc 接口。未启动时 CLI 明确提示先运行 `adrt host` 并退出。主 UI 可显示重试按钮，均不创建密钥或启动节点。

**Host 重启**：rc 将 NodeRequest 保存到 OnceLock。首版允许提示重开大厅。若要自动恢复，让固定回调引用可替换的已验证客户端，断线后重新发现地址和 token，核对数据目录、endpoint 与服务地址，重新拉取快照。只恢复读取，执行、点击、复制等结果未知的操作不自动重发。不能假设现有 Viewer 必然随 Host 重启恢复。

<a id="api"></a>
## 2. 统一入口与并发

```mermaid
flowchart LR
    A[具名方法] --> B[本机回环连接与 token 校验]
    B --> C{请求类型}
    C -->|JSON| D[校验版本 ID 方法和参数]
    D --> E{操作}
    E -->|诊断| F[读取快照]
    E -->|账号或设备| G{前台操作占用}
    G -->|是| H[返回 busy]
    G -->|否| J[等待已开始的后台操作后执行]
    F --> K[返回 result 或 error]
    J --> K
    C -->|rc 文本| L[白名单检查后交给节点]
```

| 入口 | 输入 | 输出 |
| --- | --- | --- |
| `info()` → `runtime.info` | 无 | `{ api_version, runtime_version, server_origin, endpoint_id, methods, heartbeat }` |
| `status()` → `runtime.status` | 无 | [RuntimeStatus](#events)，只读内存 |
| `identity()` → `device.identity` | 无 | `LocalDeviceInfo`，只含路径和公钥标识 |
| 内部 `call` | `method, params` | 反序列化后的结果，或 `{ code, message, status? }` |

只在协议层使用 JSON。复用现有 Operation 和参数结构，在一处维护方法名和参数校验，客户端保留 HTTP 错误状态。连接时检查发现文件、endpoint 和规范化后的密钥路径。每个 v1 连接仍只处理一帧请求，复用客户端不等于复用 TCP 连接。请求上限 64 KiB，响应 4 MiB。超时后写入结果未知，先查询，禁止自动重发。密码、token、私钥、证明和原始请求不进日志或事件。

保留前台互斥和服务锁的不同用途。第一个前台请求可等待已开始的心跳，第二个立即返回 `busy`。诊断和 rc 不排队。当前成员刷新用 `lock().await`，心跳用 `try_lock()`，两者并不相同。建议成员刷新遇忙短暂延后，避免在前台写入后堆积。若持续无法核验，按第 6 节清理临时成员。

<a id="auth"></a>
## 3. 账号与会话

```mermaid
flowchart TD
    A[账号调用] --> B{操作}
    B -->|注册| C[创建用户并返回]
    B -->|登录| D{已有有效会话}
    D -->|有| E[提示先退出]
    D -->|无| F[验证账号并保存凭据]
    F -->|保存失败| G[尝试撤销新令牌并报错]
    F -->|成功| H[尝试绑定本机一次]
    H --> I[返回用户和绑定结果]
    B -->|恢复或查询| J[验证共享会话并返回用户或未登录]
    B -->|退出| K[撤销并清凭据和临时成员]
```

| 方法 → 现有 IPC | 输入 | 输出 |
| --- | --- | --- |
| `register` → `auth.register` | `username, password: String` | `User`，不自动登录 |
| `login` → `auth.login` | 同上 | `{ user: User, device_bound: bool, binding_error?: ApiError }` |
| `restore` → `auth.restore` | 无 | `{ authenticated: bool, user: User? }` |
| `me` → `auth.me` | 无 | `User`，无会话则报错 |
| `logout` → `auth.logout` | 无 | `()`，JSON 为 null |

Host 默认通过 `FileSessionStore` 按数据目录及账号服务地址隔离会话。`--session-store keyring` 保留旧的跨目录共享行为。两者不相互回退，详见[会话存储](../README.md#session-storage)。

`User` 包含 `id, username, role, status, created_at`。绑定冲突 409 时登录仍成功，UI 可单独重试绑定。401 清理会话，网络失败保留凭据。恢复会话不会重绑。退出不停止心跳或删除密钥。

<a id="device"></a>
## 4. 设备码、绑定与管理

```mermaid
flowchart TD
    A[设备调用] --> B{操作}
    B -->|取码| C{已有本机记录}
    C -->|有| D[返回十位设备码]
    C -->|无| E[匿名挑战签名并核对 endpoint]
    E --> F[缓存本机设备] --> D
    B -->|绑定| G[同步会话并确保已有设备码]
    G --> H[账号挑战签名并校验设备码]
    H --> I[同步服务端名称并返回设备]
    B -->|查询或管理| J[同步会话并检查归属]
    J --> K[目录或详情]
    J --> L[显式改名并同步本机名称]
    J --> M[解绑后清临时成员并保留心跳]
```

| 方法 → 现有 IPC | 输入 | 输出 |
| --- | --- | --- |
| `get_device_code` → `device.code` | 无 | Rust 返回 `String`，v1 保留 `{ device_code }` |
| `bind_device` → `device.bind` | 无 | `Device`，重复绑定保留当前名称 |
| `list_devices` → `device.list` | 无 | `Vec<Device>`，自动分页 |
| `directory` → `device.directory` | 无 | `{ user, devices }`，在同一操作内读取 |
| `device` → `device.get` | `device_code` | `Device` |
| `rename_device` → `device.rename` | `device_code, name` | 更新后的 `Device` |
| `unbind_device` → `device.unbind` | `device_code` | `()` |

`Device` 复用 [现有类型](../../../crates/aidesk-device/src/types.rs)，包含 `id, device_code, endpoint_id, name, platform, runtime_version, created_at, bound_at?, last_seen_at?, online, is_current`。设备码为十位数字字符串，保留前导零。身份、注册与绑定细节只在 DeviceService 维护。

<a id="heartbeat"></a>
## 5. 独立心跳

```mermaid
flowchart LR
    A[Host 启动] --> B[立即尝试心跳]
    B --> C{结果}
    C -->|成功| D[记录成功时间并等待 30 秒]
    C -->|忙| E[等 5 秒]
    C -->|网络限流或服务异常| F[按 5 至 60 秒退避]
    C -->|设备不存在| G[清本机记录并保留密钥]
    G --> H[等 30 秒后重新取码]
    C -->|其他错误| H
    D --> B
    E --> B
    F --> B
    H --> B
```

| 方法 → 现有 IPC | 输入 | 输出 |
| --- | --- | --- |
| `heartbeat` → `device.heartbeat` | 无 | 一次签名心跳返回的 `Device`，不启动新循环 |
| `heartbeat_status` → `device.heartbeat.status` | 无 | `{ state, device_code?, last_success_at?: Unix秒, error? }` |

自动心跳不访问账号凭据。退避依次为 5、10、20、40、60 秒，成功后重置。临时失败保留上次成功时间。诊断状态描述自动任务，远端列表中的在线状态由服务端按 90 秒窗口判断。

<a id="peers"></a>
## 6. 账号成员与大厅目录

```mermaid
flowchart TD
    A[启动或每 30 秒刷新] --> B[同步共享会话]
    B -->|有效| C[拉取完整设备列表]
    D[前台列表或目录查询] --> C
    C --> E{包含本机 endpoint}
    E -->|是| F[把其他 endpoint 交给 RcService]
    E -->|否| G[清空临时成员]
    B -->|无会话或核验失败| G
    C -->|后台失败| G
    H[退出 换号 解绑] --> G
    C -->|前台成功| I[返回目录给 UI]
```

| 接口 | 输入 | 输出 |
| --- | --- | --- |
| 内部 `refresh_account_peers` | 无 | `()`，更新或清理临时成员 |
| 内部 `sync_directory_peers` | `devices: &[Device]` | 交给 `AccountPeerSync` 的其他成员 endpoint 集合 |
| 大厅 `load` | `RuntimeClient` | `LobbyDirectory`，含设备项和用户提示 |

建议每轮只允许一次后台刷新，遇忙 5 秒后重试，连续一个刷新周期未能取得锁时清空临时成员。防止旧请求在换号后回填，沿用同一服务锁内读取与同步。大厅定时拉取目录。成员身份只用于识别，不能绕过远控确认或改写持久授权。

<a id="remote"></a>
## 7. 统一远控入口与授权

[从连接 Host 到执行第一条命令](../README.md#remote-start) · [交互终端](../README.md#remote-shell) · [上传与下载](../README.md#remote-copy) · [窗口、截图与控件](../README.md#remote-desktop) · [Viewer 生命周期](../README.md#remote-viewer)

`runtime.remote()` 返回借用当前客户端的 `RemoteService`，无需启动节点或新进程。每次业务调用都按当前账号查询设备。CLI 的 exec、shell、cp、desktop、view 共用同一解析方法。已有配对、直连和授权逻辑继续由 rc 负责。

```mermaid
flowchart TD
    A[设备码与操作参数] --> B[RemoteService.resolve]
    B --> C[Host 校验十位设备码并调用 device.get]
    C -->|账号无效或无权访问| D[返回错误]
    C -->|成功| E[返回设备码 endpoint 与名称]
    E --> F[用户侧 rc 通过本机 IPC 获取路由与证明]
    F --> G{对端验证身份与操作权限}
    G -->|拒绝| D
    G -->|授权| H[执行操作并向调用者返回结果]
```

| 已实现 Rust 接口 | 输入 | 输出 |
| --- | --- | --- |
| `runtime.remote()` | 无 | `RemoteService<'_>` |
| `remote.resolve(device_code).await` | 十位 ASCII 数字字符串，保留前导零 | `RemoteTarget { device_code, endpoint_id, name }`，字段均为 String |
| `remote.exec(device_code, command, options).await` | 设备码、非空命令和 ExecOptions | [ExecResult](#terminal) |

调用 `exec` 时无需预先调用 `resolve`。一次操作只解析一次，解析后释放账号锁。设备目录和在线标记不能授予控制权。Host 继续提供已有的节点 IPC，不增加 `remote.exec` JSON 方法、任务表或输出存储。用户侧处理终端、文件、截图和窗口。

<a id="terminal"></a>
## 8. 命令执行与交互终端

```rust
use aidesk_runtime::{ExecOptions, RuntimeClient};

let runtime = RuntimeClient::connect(Some(data_dir)).await?;
let status = runtime.status().await?;
let remote = runtime.remote();
let result = remote.exec("0123456789", "hostname", ExecOptions::default()).await?;
```

```mermaid
flowchart TD
    A[校验命令并解析设备] --> B[用户侧打开 rc 会话并等待授权]
    B -->|失败| C[返回错误]
    B -->|前台命令| D[发送命令并关闭输入]
    D --> E[分别收集 stdout 和 stderr]
    E --> F[退出或超时后返回 ExecResult]
    B -->|CLI| G[按选项转发输入和输出或打印 JSON]
    B -->|交互 shell| H[连接当前终端直到退出]
```

| ExecOptions 输入 | 默认值 | 语义 |
| --- | --- | --- |
| `cwd: Option<String>` | `None` | 对端默认工作目录 |
| `shell: ShellKind` | 沿用 rc 默认值 | 由对端按平台选择解释器 |
| `timeout_secs: u64` | 120 | 远程命令执行时限，0 表示不限，不包含解析和等待授权 |
| `admin: bool` | false | 请求提权，仍由对端核验 |
| `max_output: usize` | 1 MiB | 每个输出流独立计算字节上限，0 表示不限 |

| ExecResult 输出 | 语义 |
| --- | --- |
| `exit_code: i32` | 保留对端退出码，非零也返回结果 |
| `stdout, stderr: String` | 分流收集，非 UTF-8 字节用替代字符表示 |
| `timed_out: bool` | 实际超时为 true，单独退出 124 不算超时 |
| `truncated: bool` | 任一流超限为 true。保留约 40% 开头和 60% 末尾，按 UTF-8 边界调整，省略提示另计 |
| `duration_ms: u64` | rc 开始连接至结束的耗时，不含账号目标解析 |

结构化调用在阻塞线程运行 rc，直接读取协议帧，不接管进程标准流。参数、目标解析、连接和授权失败返回 `Err`。连接中断时命令可能已执行，不自动重试。调用方放弃等待不会取消远端命令。CLI 继续支持流式输出、管道、`--stdin`、`--file`、`--json`、`--detach`，默认不截断。两种入口共用 rc 执行逻辑。

`remote.shell(device_code).await` 要求标准输入和输出连接到当前终端。同一进程只允许一个 shell，正常结束返回退出码，断线返回错误。两条路径均回收读键线程并恢复终端模式。请等待调用结束，丢弃 future 不会取消阻塞线程。窗口化终端和异步任务管理暂缓。

<a id="copy"></a>
## 9. 文件传输

```mermaid
flowchart LR
    A[源和目标] --> B{恰好一端远程}
    B -->|否| C[返回参数错误]
    B -->|是| D[拆出方向 设备码 本地与远端路径]
    D --> E[解析目标并通过 rc 授权]
    E --> F[应用排除规则和大小限制]
    F --> G[上传或下载并报告进度]
    G --> H[完成或报告失败]
```

| 接口 | 输入 | 输出 |
| --- | --- | --- |
| 现有 `cp` | `from, to, exclude[], max_size_mib=0, admin`，远端格式为 `设备码:路径` | 成功退出 0，出错返回失败 |
| 内部 `parse_copy` | 上述参数 | `{ direction, device_code, local_path, remote_path, excludes, max_bytes, admin }` |
| `remote.upload` | `device_code, local_path, remote_path, options` | `CopyResult { files, bytes, duration_ms }` |
| `remote.download` | `device_code, remote_path, local_path, options` | 同上，选项含排除规则、大小限制与提权请求 |

CLI 在边界转换 MiB，保留 Windows 盘符。现有复制由调用进程操作本地文件。Rust 接口在调用者的用户上下文操作本地文件。本地传 `AsRef<Path>`，远端传目标平台的绝对路径字符串，不带设备码前缀。`CopyOptions { excludes, max_bytes, admin }` 默认不限大小、无排除项、不提权。失败返回错误，已写入的文件可能保留。若 Host 切换为系统服务，本地文件由用户侧 helper 打开，禁止让高权限服务代读任意路径。文件内容走 rc 数据通道。

<a id="desktop"></a>
## 10. 窗口、截图与桌面操作

```mermaid
flowchart TD
    A[校验参数并解析目标] --> B[对端授权并检查桌面能力]
    B --> C{操作}
    C -->|windows| D[枚举显示器和窗口]
    C -->|shot| E[选择窗口 屏幕或区域并编码]
    E --> F[向用户侧返回图片字节]
    C -->|ui| G[查控件树或执行单次操作]
    D --> H[返回结果]
    F --> H
    G --> H
```

Rust 接口直接读取 rc 的元数据和图像帧。CLI 继续输出文本、JSON 或文件。`UiAction` 与 CLI 共用带类型的操作参数。

| 新增方法 | 输入，均另含 `device_code` | 输出 |
| --- | --- | --- |
| `remote.windows` | `filter?, wait_secs=0` | `WindowList { monitors, windows }`，窗口含句柄、标题和边界 |
| `remote.screenshot` | `ScreenshotOptions`，可指定 hwnd、monitor、region [x,y,w,h]、vdisplay、格式 jpg/png，默认宽度上限 1280、质量 82 | `{ bytes: Vec<u8>, width, height, format }`，由用户侧保存到 `out` |
| `remote.ui_action` | `action`，使用下表的带类型参数 | 查询返回 `UiResult::Tree(Vec<UiNodeInfo>)`，动作返回 `UiResult::Done` |

| action | 参数 |
| --- | --- |
| `tree` | `hwnd?, max_depth=6, max_nodes=120` |
| `invoke` / `set_value` | `hwnd, name?, auto_id?`，调用可带 `control_type`，设置值另传 `value` |
| `click` | `x, y, button, double, hwnd?, bg, vdisplay` |
| `type` / `key` | `hwnd?, vdisplay`，输入另传 `text, enter, raw_keys`，按键另传 `combo` |
| `scroll` / `focus` | 滚动传 `x, y, delta, horizontal`，聚焦传 `hwnd, vdisplay` |

图片走 rc 数据通道，调用者决定展示或保存。点击、输入等有副作用的操作不能自动重放。

<a id="viewer"></a>
## 11. Viewer 与用户桌面会话

### 11.1 回调具体发生在哪里

这里有三种不同的通信。以点击大厅中某台设备为例：

1. **同进程函数调用。** [main.rs](../src/main.rs) 在桌面入口安装 [RuntimeDesktop](../src/desktop_bridge.rs)。rc 通过 [DesktopHost](../../../third_party/remote-control/apps/remote-control/src/embedded/desktop_bridge.rs) 调用该对象。这个 trait 名中的 Host 指提供窗口能力的应用，与后台 `adrt host` 是两个角色。调用本身不启动进程，也不发网络请求。
2. **本机 Host IPC。** rc 调用大厅传入的 `NodeRequest` 闭包。闭包内部通过本地 IPC 把节点请求交给已运行的 Host，例如 `dial-proof`。Host 返回路由和证明，实际是否允许控制仍由对端 rc 判断。这里没有创建窗口的要求。
3. **子进程管道。** [非 Windows 大厅](../../../third_party/remote-control/apps/remote-control/src/lobby/backend.rs) 确实会启动用户侧 Viewer。父进程用 stdin 传临时会话密钥与证明，用 stdout 接收状态，再在父进程内调用回调。管道也是进程间通信，但不经过 Host 的 JSON 接口。

| 现有桌面回调 | 输入 | 输出与实际作用 |
| --- | --- | --- |
| `session_event` | `{ target: EndpointId, phase: SessionPhase }` | `()`。当前 Runtime 实现写 stderr。建议向 UI 事件队列投递后立即返回，避免从后台线程重入 GUI |
| `viewer_command` | rc 生成的参数列表 | 未启动的 `Command`，映射到当前程序的 `__rc-view`。用户侧 rc 负责启动、观察、取消和回收 |
| `open_terminal` | `key_path, target` | `()`，在当前用户桌面打开终端。可能启动用户进程 |

### 11.2 两种方案的选择

| 比较项 | A · UI 在本地打开 Viewer，节点请求走 IPC（采用） | B · UI 发打开请求，Host 负责启动 Viewer |
| --- | --- | --- |
| 进程复用 | Windows 大厅主窗口及直接 view 可复用发起进程，其他路径沿用现有子进程 | 如果每次由 Host spawn，会增加启动和回收路径。若转给已存在的 UI，则仍可复用进程，但需额外反向通道 |
| 窗口与焦点 | 发起方知道当前用户、窗口、主线程和显示器 | 需要选择目标登录会话、定位 UI、协调焦点和退出 |
| 状态与故障 | 直接接收本地状态。进程内 Viewer 异常可能影响大厅，子进程隔离更好 | 便于集中跟踪，但需维护会话归属、进程失联与清理 |
| UI 全部退出后 | 自有窗口按现有生命周期关闭，Host 继续在线 | 若要求会话独立存活，需要独立用户侧 Viewer 或代理，不能只靠 Host 持有状态 |
| 系统服务适配 | 控制端窗口始终由用户侧创建 | 服务无法可靠地直接显示用户窗口，需要额外的会话代理 |
| 适用需求 | 用户主动点击、CLI 诊断、绝大多数主 UI 场景 | 仅在外部程序要求唤起另一个已运行 UI 或跨 UI 接管时考虑转发 |

**结论**：IPC 和创建进程可以独立选择。常规路径不新增 `host.open_view`。若以后 CLI 需要复用已经运行的 AIDesk 窗口，优先通过同用户、同登录会话的 UI 单实例通道传递打开意图，目标 UI 重新验证目标并创建窗口。不要让 Host 接收任意可执行文件、参数或密钥。这里没有做启动耗时实测，选择依据是现有实现和会话归属。

### 11.3 推荐调用流程

```mermaid
sequenceDiagram
    participant U as Lobby 或主 UI
    participant V as 用户侧 rc 与 Viewer
    participant H as 常驻 Host
    participant R as 对端 Node
    opt 账号设备码入口
        U->>H: device.get
        H-->>U: endpoint 和名称
    end
    U->>V: 本地 open_view
    V->>H: NodeRequest 获取路由与证明
    H-->>V: 连接所需数据
    alt Windows 大厅主窗口或直接 view
        V->>V: 在当前进程运行 Viewer
    else 现有非 Windows 大厅
        V->>V: 用户侧创建子进程并接管管道
    end
    V->>R: 建立连接并请求授权
    R-->>V: 等待或允许或拒绝
    V-->>U: 本地事件更新界面
    opt 已获授权
        R-->>V: 经 rc 直连或中继返回画面
        V->>R: 允许控制时发送输入
    end
    U->>V: 关闭本地会话
    V-->>U: 清理完成后通知终态
```

| desktop 构建的用户侧接口 | 输入 | 输出 |
| --- | --- | --- |
| `remote.open_view` | `device_code, options: ViewOptions` | `SessionHandle`，表示本地已受理，连接结果看事件 |
| `handle.close()` | 无 | `()`，只请求结束该会话，资源释放后发终态 |
| `handle.on_session_event(callback).await` | `{ local_id, target, phase }` | `()`，仅更新所属 UI |
| 现有直接 `view` | `device_code, view_only, addr[], no_public, display?, fps?, mbps?, seconds?` | 当前命令进程运行窗口，正常退出返回 0 |

`open_view` 在用户侧启动独立的桌面版 `aidesk-runtime __rc-view`，每个进程拥有自己的 GUI 主线程。默认查找调用程序同目录下的二进制，可用 `ViewOptions.executable` 指定绝对路径。直接 `view` 和大厅继续沿用上面的调用流程。Host 不启动窗口。

同一调用进程每个目标只允许一个受管窗口。用 `handle.next_event().await` 逐条读取，或用 `on_session_event` 在调用任务中分发。事件含 local_id、target 和 phase。状态包括 Connecting、Waiting、Connected、Paused、Closed、Failed、Cancelled。关闭请求可重复发送，丢弃句柄也会请求关闭。子进程通过 stdin 管道关闭检测父进程退出；等待清理超时后强制结束。回收后释放目标并发限制并发送唯一终态。

新 AIDesk UI 若能直接集成 rc 且 GUI 事件循环兼容，优先在本进程打开。若是无法直接嵌入原生窗口的前端，使用用户侧原生适配器或现有 Viewer 子进程。Windows 分屏副窗仍可能启动子进程。不要仅为减少进程数强行合并不同的 GUI 事件循环。

<a id="events"></a>
## 12. 统一状态与轮询

```mermaid
flowchart LR
    A[账号操作及后台成员刷新] --> S[Host 内存快照]
    B[设备码与自动心跳] --> S
    C[UI 定时或操作后调用 status] --> D[runtime.status]
    S --> D
    N[rc 节点是否关闭] --> D
    D --> E[RuntimeStatus]
    E --> F[刷新界面]
    F --> C
```

`runtime.status().await` 和 `adrt status` 都调用 JSON v1 的 `runtime.status`，输入为 `{}`。读快照不访问 HTTP 或凭据库，不等待账号操作锁。响应只描述 Host 已知的最近状态，不能用于授权。

| RuntimeStatus 字段 | 含义 |
| --- | --- |
| `version: String` | Host 程序版本，协议版本仍由 `runtime.info` 提供 |
| `endpoint_id: String` | 本机节点身份 |
| `device_code: Option<String>` | 最近已知本机设备码，尚未取得时为空 |
| `user: Option<User>` | 最近已知用户，未恢复或已退出时为空，不含令牌 |
| `heartbeat: HeartbeatStatus` | 自动心跳的状态、设备码、最近成功时间和错误码，见第 5 节 |
| `node_running: bool` | 本地 rc 节点仍在运行。Host 无法连接时调用返回错误 |

现有大厅每 15 秒读取目录和状态，Host 每 30 秒核验账号成员。主 UI 可每 3～5 秒读一次快照，目录按 15～30 秒刷新。登录、退出等操作后立即重读，断线后重新连接。外部账号变化在下次会话同步后可见。保留 `host-status`、`runtime.info`、`device.heartbeat.status` 供已有客户端使用。后续有实时需求再考虑订阅。

<a id="platform"></a>
## 13. 未来 Host 做成服务时的边界

### 13.1 先区分控制端与被控端

控制端是人在本机看远端画面，Viewer 随用户操作启动。被控端是别人连到本机，可能需要本机截屏、注入输入、显示同意弹窗、获取剪贴板或启动终端。**即使本机从来不打开 Viewer，被控端仍可能依赖用户桌面。** Lobby 关闭后，已经登录的用户应仍可接收需要确认的请求。

现有 [RcService](../../../crates/aidesk-rc/src/lib.rs) 启动内嵌 Node。[rc hosting](../../../third_party/remote-control/apps/remote-control/src/node/hosting.rs) 包含桌面是否可见、弹窗与授权判断。[host_process](../../../third_party/remote-control/apps/remote-control/src/embedded.rs) 在 macOS 桌面构建中还涉及权限请求和主运行循环。因此不能直接将现有二进制以 SYSTEM 或 root 身份注册为后台服务，并假设现有桌面、凭据和命令行为保持不变。

| 需求 | 推荐部署 | 边界 |
| --- | --- | --- |
| 关闭 UI 后保持在线，用户仍已登录 | **首选，按用户常驻 Host** | 当前用户持有设备服务与 Node，沿用用户凭据。桌面构建仍需正确图形会话和权限。无需新增常驻代理 |
| 开机后无人登录也需设备在线 | **后续，系统 Host 加用户会话代理** | 系统 Host 只承担设备身份、匿名心跳、节点网络和授权协调。每个登录会话按需注册代理，承接用户能力 |
| 登录前控制、锁屏交互、UAC 安全桌面 | 单独的平台项目 | 首版不支持。不能从“系统服务已在线”推导出这些能力可用 |

### 13.2 平台差异

| 平台 | 首版常驻方式 | 系统级运行的主要问题和处理 |
| --- | --- | --- |
| Windows | 登录后在交互用户会话启动 Host | [Windows 服务位于 Session 0](https://learn.microsoft.com/en-us/windows/win32/services/interactive-services)，不能依赖服务窗口与用户交互。将确认、采集和输入留在对应用户会话。控制台、快速切换和 RDP 并存时校验用户 SID 及会话 ID |
| macOS | 登录用户的 LaunchAgent，保留桌面运行循环 | [LaunchDaemon 与用户 Agent 分属不同上下文](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/DesigningDaemons.html)。由用户侧组件处理界面，分别验证[屏幕录制](https://support.apple.com/guide/mac-help/control-access-to-screen-and-system-audio-recording-mchld6aa7d23/mac)与[辅助功能](https://support.apple.com/guide/mac-help/allow-accessibility-apps-to-access-your-mac-mh43185/mac)授权。不要假定原应用的权限会转移到新程序 |
| Linux | systemd 用户服务或桌面自启动，桌面组件绑定图形会话 | [图形会话与用户服务的生命周期不同](https://www.freedesktop.org/software/systemd/man/latest/systemd.special.html#graphical-session.target)。系统服务不能假定可用的 X11、Wayland 或会话总线。Wayland 需按桌面环境探测 [RemoteDesktop Portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html) 等能力，可能需要本机用户确认 |

这是部署设计，未验证当前 rc 在每个平台的全部桌面后端。尤其不能据此宣称 Linux 已支持图形远控或 Wayland 无人值守。

### 13.3 系统级部署时的请求流程

```mermaid
flowchart TD
    A[开机启动系统 Host] --> B[加载设备身份并维持节点和匿名心跳]
    C[用户登录] --> D[平台在该用户会话启动代理]
    D --> E[验证代理身份并登记会话与能力]
    B --> F[收到远端请求]
    F --> G{既有 rc 策略是否允许继续}
    G -->|否| X[拒绝]
    G -->|是| H{能否确定已授权且可用的用户会话}
    E --> H
    H -->|无会话或目标不明确| X
    H -->|能| I{需要本机确认吗}
    I -->|是| J[由目标会话代理询问用户]
    J -->|拒绝或超时| X
    J -->|同意| K[限定用户和操作的执行请求]
    I -->|已有有效授权| K
    K --> L[用户侧代理执行并返回结果]
    L --> M[锁屏 注销或代理断开时停止相应操作并撤销能力]
```

代理由平台按登录会话启动，生命周期独立于大厅。它服务于**被控端**，无须为每次打开 Viewer 再启动代理。需要先在 rc 内部分离授权与具体桌面执行，保留一个设备节点。媒体数据使用专用受控传输，禁止把每帧画面塞入 JSON v1。

| 未来内部接口 | 输入 | 输出 |
| --- | --- | --- |
| `register_session` | 已认证的本地连接、支持的能力、锁屏状态 | `session_ref`，绑定操作系统确认的用户和会话，随连接失效 |
| `request_consent` | `session_ref, request_id, peer, operation, deadline` | `allow / deny / timeout`，只对本次请求有效 |
| `begin_operation` | `session_ref, request_id, operation, scoped_grant` | 受限操作句柄或 `desktop_unavailable / permission_denied` |
| `end_operation` | 受限操作句柄 | 释放对应资源，允许重复关闭 |

这组接口不加入普通 UI 命令白名单。首版按用户运行时无需实现。多个登录会话并存且尚无明确选择策略时拒绝请求，不按“最近登录”猜测。无人登录时允许设备在线，禁止自动同意确认、借用其他用户桌面或改用系统账号执行。

### 13.4 迁移前必须解决的四件事

1. **设备身份与账号凭据。** 当前 DeviceService 同时使用设备私钥和用户凭据。系统模式须分离设备签名与账号会话，系统 Host 保管机器密钥，用户侧保管个人令牌。只为既有业务挑战提供受限签名，不开放通用签名。多用户设备首版限定一个明确的绑定所有者，退出或会话变化时清理相应临时成员。迁移前明确沿用哪一份密钥，不能因服务账号的主目录变化而默默生成新设备码。
2. **客户端发现。** [RuntimeClient::from_key](../src/runtime_client.rs) 目前校验本地密钥路径，[Viewer 子命令](../src/view.rs) 也依赖该路径。系统模式改用受保护的实例标识和会话端点，拆开用户日志、设置目录和机器密钥路径。保留现有同用户 v1，跨用户服务另做版本协商，不能放宽密钥目录权限。
3. **本机鉴权。** 当前回环 TCP 加发现文件 token 适用于现有信任边界。跨权限运行时建议使用 Windows 命名管道与 ACL、macOS XPC 或 Unix 域套接字及对端凭据校验。按调用者和登录会话限制方法，禁止直接跨权限透传旧 rc 文本命令。
4. **执行权限。** 远端 exec、shell、文件读写、截图和输入必须在获授权的目标用户上下文执行。若 rc 仍在服务进程中直接执行这些操作，系统级部署应禁用相关能力。不能将 `admin` 标志解释成默认使用服务权限。

### 13.5 安装、恢复与更新

```mermaid
flowchart LR
    A[校验安装包] --> B[注册用户级 Host 或系统托管项]
    B --> C[启动并验证节点与本地 IPC]
    C -->|正常| D[独立运行]
    C -->|升级失败| E[回滚程序和启动配置]
    D -->|异常退出| F[平台限次退避重启]
    F --> C
    D -->|主动停止| G[等待写入完成并释放资源]
```

| 平台操作 | 输入 | 输出 |
| --- | --- | --- |
| `install / update` | 已签名程序包、版本、托管范围、数据目录 | 安装版本、健康检查或回滚结果 |
| `start / stop / status` | 本地实例标识 | 进程状态、版本、最近错误 |
| `uninstall` | 实例标识 | 移除托管项及程序，默认保留身份和用户数据 |

托管操作只由平台管理器或有权限的安装器执行。断网只触发心跳重试，身份损坏停止并提示修复。分别报告节点就绪、账号登录和桌面可用状态。

## 14. 代码布局与测试迁移

[lib.rs](../src/lib.rs) 为同包二进制和集成测试提供 Host、RuntimeClient 和业务类型。桌面构建另提供大厅入口。

```text
apps/aidesk-runtime/
  src/
    lib.rs             对外入口
    host.rs            启停和后台任务所有权
    device_api.rs      共享服务锁、会话协调与成员同步
    device_api/protocol.rs  JSON v1 参数、分发和错误映射
    heartbeat.rs       周期、退避和诊断
    ipc.rs             发现、认证、帧和 rc 白名单
    runtime_client.rs  方法调用、响应校验、状态快照
    remote_service.rs  设备码解析、前台命令和交互终端
    remote_service/    transfer.rs、gui.rs、viewer.rs
    remote.rs          CLI 远控命令分派
    command.rs         RuntimeClient 的 rc 适配方法
    main.rs            命令解析、启动与退出码
    terminal.rs / copy.rs / desktop.rs / view.rs
    lobby.rs / lobby/directory.rs / desktop_bridge.rs
  tests/
    common/mod.rs      双节点及生命周期测试共用的设备服务夹具
    runtime_api.rs     CLI 子进程、模拟 HTTP、共享会话和目标解析
    host_lifecycle.rs  重复启动、回滚、停止与重启
    remote_flow.rs     双节点授权、终端与复制
    identity_cli.rs / terminal_cli.rs / lobby_cli.rs
```

| 现有测试 | 迁移方式 | 需要保留的覆盖 |
| --- | --- | --- |
| [设备模块单测](../src/device_api/tests.rs) 与 [CLI 集成测试](../tests/runtime_api.rs) | 私有状态测试保留在模块中，CLI 用例运行实际二进制并连接测试 Host | 分页、登录与绑定冲突、清凭据、重启不重绑、错误脱敏、并发写与停止 |
| [生命周期](../tests/host_lifecycle.rs) 与 [双节点](../tests/remote_flow.rs) | 生命周期与双节点分开。用现有 IPC 的 code、paste、peek 做测试配对，无需访问私有节点句柄 | 节点锁、启动回滚、未授权拒绝、命令退出码、嵌套二进制复制。双节点用例要求非回环 IPv4 |
| [ipc.rs](../src/ipc.rs)、[heartbeat.rs](../src/heartbeat.rs) 相关测试 | 传输层假节点、白名单函数、短周期注入和内部锁时序保留模块单测 | 无需公开原始节点回调、测试时钟或锁 |
| [大厅](../src/lobby.rs)、[目录](../src/lobby/directory.rs)、[桌面桥接](../src/desktop_bridge.rs) | 删除大厅自建节点成功的旧预期。用进程测试验证缺少 Host 和退出行为，私有目录转换与回调保留单测 | 无 Host 不创建身份，关闭大厅后 IPC 仍可用，窗口启动参数原样传递 |
| [现有 tests](../tests/) | 沿用三个 CLI 文件及默认、desktop 两套构建 | 缺 Host 不创建身份、不提示密码，内部命令隐藏 |

集成测试和命令行均通过 `Host::start(service, allowed)` 启动节点。测试使用内存凭据、临时目录和本机 HTTP，避免触碰真实系统凭据。需要私有访问的单测可放在相应模块的 `tests.rs`。[双 Host 文件会话测试](../tests/remote_flow/file_sessions.rs) 连接独立的本地账号服务和 MySQL，验证跨目录隔离、重启、退出、撤销及远控。

<a id="steps"></a>
## 15. 实施顺序与验收

第一阶段已完成手动启动、单 Host 和客户端分离。第二阶段对应步骤 1，第三阶段按步骤 2～7 逐项统一远控 Rust 接口。下表进度只描述新接口，已有 CLI 能力继续保留。

| 步骤 | 进度 | 验收重点 |
| --- | --- | --- |
| 1. [状态快照](#events) | 已实现 | 登录、退出、外部凭据变化、心跳和节点状态一致，慢请求期间可查询 |
| 2. [RemoteService](#remote) | 已实现 | 五类 CLI 共用设备码解析，拒绝越权目标，不缓存授权 |
| 3. [前台 exec](#terminal) | 已实现 | 双节点实测输出分流、非零退出、超时、截断、撤权和 CLI JSON |
| 4. [shell](#terminal) | 已实现 | 复用本地终端，退出、断线后恢复终端状态 |
| 5. [上传与下载](#copy) | 已实现 | 验证目录、二进制内容、大小限制和失败报告 |
| 6. [桌面操作](#desktop) | 已实现 | 返回窗口列表、截图字节和控件结果，操作失败不重放 |
| 7. [Viewer](#viewer) | 已实现 | 用户侧打开、关闭及回收窗口，Host 不创建 Viewer |

平台托管与系统服务按第 13 节独立评估，不作为以上步骤的前置条件。

实施时从仓库根目录运行以下检查，图形桌面和平台托管需另做真机验证。

```sh
cargo fmt -p aidesk-runtime -- --check
cargo test -p aidesk-runtime --locked
cargo test -p aidesk-runtime --features desktop --locked
```
