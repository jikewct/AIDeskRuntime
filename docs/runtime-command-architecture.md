# Runtime 命令调用链与通信架构总结

整理日期：2026-12-26。

本文保存本次讨论确认的架构与调用路径，源码基线为主仓库 `d7f57ef`、
`third_party/remote-control` 子模块 `5ef02dd`。工作区中正在进行的未提交改造不计入本总结；
后续接口变化以源码及 [Runtime IPC 文档](../apps/aidesk-runtime/IPC.md) 为准。

## 1. 角色与职责

| 角色 | 职责 | 主要文件 / 接口 |
| --- | --- | --- |
| CLI | 解析命令、发现正在运行的 Runtime、提交请求、输出结果 | [main.rs](../apps/aidesk-runtime/src/main.rs)、[runtime_client.rs](../apps/aidesk-runtime/src/runtime_client.rs)：`RuntimeClient::connect/request` |
| Runtime / Host | 统一持有配置，装配 DeviceService、RcService，启动 IPC 和后台心跳，协调生命周期 | [host.rs](../apps/aidesk-runtime/src/host.rs)：`Host::start_with_allowed/stop` |
| IPC Server | 本地 token 鉴权、长度帧读写、JSON 与 rc 文本请求分流 | [ipc.rs](../apps/aidesk-runtime/src/ipc.rs)：`Server::start`、`Client::request`、`request_allowed` |
| DeviceApi | JSON 方法解析、参数校验、账号设备操作协调、诊断状态读取 | [device_api.rs](../apps/aidesk-runtime/src/device_api.rs)：`DeviceApi::request/execute` |
| DeviceService | 账号会话、本机身份、设备目录、注册、解绑与签名心跳 | [service.rs](../crates/aidesk-device/src/service.rs)：`DeviceService` |
| AuthClient | 调用账号设备 HTTP API | [client.rs](../crates/aidesk-device/src/client.rs)：`AuthClient` |
| RcService | 根据 Runtime 转交的身份启动和管理 rc Node，提供请求与账号节点同步回调 | [lib.rs](../crates/aidesk-rc/src/lib.rs)：`RcService::start_with_allowed/request_handler/account_peer_sync` |
| rc Node | 设备路由、身份凭证、授权、连接池、远控会话和状态 | [node/request.rs](../third_party/remote-control/apps/remote-control/src/node/request.rs)：`Node::request`；[node/hosting.rs](../third_party/remote-control/apps/remote-control/src/node/hosting.rs) |
| CommandClient / rc embedded | CLI 远控命令适配，调用 rc 客户端能力并注入本地 IPC 回调 | [command.rs](../apps/aidesk-runtime/src/command.rs)、[embedded.rs](../third_party/remote-control/apps/remote-control/src/embedded.rs) |
| DesktopHost | 用户桌面侧窗口、终端和会话回调桥接 | [desktop_bridge.rs](../apps/aidesk-runtime/src/desktop_bridge.rs)：`viewer_command/open_terminal/session_event` |
| aidesk-server | 提供账号、设备目录及在线记录 API，不转发终端或桌面数据 | [lib.rs](../apps/aidesk-server/src/lib.rs)、[devices.rs](../apps/aidesk-server/src/devices.rs) |

Runtime 是宿主程序，Host 是其装配与生命周期对象。DeviceService、DeviceApi、RcService、
rc Node 属于同一 Host 进程内的逻辑模块，并非分别部署的 RPC 服务。
CLI、Lobby、Viewer 按启动方式可位于其它进程；Lobby 也能创建自己的 Host。

RcService 不直接依赖 DeviceService。身份配置与同账号设备信息由 Runtime 转换、转交。

## 2. 整体调用流程

```mermaid
flowchart TD
    CLI[CLI / Lobby] --> Client[RuntimeClient]
    Client -->|本地 TCP：token + 长度帧| IPC
    subgraph Runtime[Host / Runtime 进程]
        IPC[同一个 IPC Server]
        IPC -->|JSON v1| API[DeviceApi]
        API -->|Rust 调用| DS[DeviceService]
        DS --> HTTP[AuthClient]
        IPC -->|Tab 分隔文本| RC[RcService 请求回调]
        RC --> Node[rc Node]
        API -->|Runtime 转交 account peers| Node
        HB[Heartbeat 后台任务] --> API
    end
    HTTP -->|HTTP 或 HTTPS / JSON| Server[aidesk-server]
    CLI -->|设备码解析后调用| CC[CommandClient / rc embedded]
    CC -->|rc 控制查询：同一 IPC| IPC
    CC -->|独立本地 TCP 代理：exec / cp / Gui 优先| Node
    Node -->|QUIC| Remote[远端 rc Node / 系统能力]
    CC -->|独立 QUIC：shell / Viewer；其它命令回退路径| Remote
```

账号设备业务命令先连接正在运行的 Host，使用 Host 的账号、服务器与代理配置，
不自行新建 DeviceService。`identity` 仍可独立初始化本机身份；`host` 负责启动宿主。
`lobby` 优先附着已有 Host，没有 Host 时创建自有 Host；附着时不创建第二个 DeviceService。

## 3. JSON IPC 和 Tab IPC 是同一个服务

两者共用同一个 `ipc::Server`、监听地址和 token 鉴权，仅 payload 格式和分流目标不同。

```text
客户端读取 node-ipc.json：address、token、endpoint_id
    ↓
连接本地 loopback TCP
    ↓
发送：token[32 字节] + request_len[u32 大端] + request[UTF-8]
    ↓
去除前导空白后，以 { 开头？
    ├─ 是 → DeviceApi：JSON 方法
    └─ 否 → rc 命令白名单 → RcService → Node.request
    ↓
接收：reply_len[u32 大端] + reply[UTF-8]
```

每个连接处理一个请求和回复。请求上限 64 KiB，回复上限 4 MiB。
这是自定义版本化协议，不是完整的 JSON-RPC 2.0。

JSON 示例：

```json
{"version":1,"id":"example-1","method":"device.get","params":{"device_code":"0123456789"}}
```

成功返回同一 `version/id` 加 `result`，失败返回 `error`。
rc 文本请求如 `snapshot`、`dial\t<endpoint_id>`、`proof\t…`、`term-proxy`，
其中 `\t` 表示实际制表符。rc 回复为命令对应的自定义文本格式。

`term-proxy` 返回的本地代理地址是另一个 TCP 数据通道，不是第二套账号设备 IPC 服务。

## 4. 当前命令与接口映射

以下 HTTP 路径统一省略 `/api/v1` 前缀。账号设备命令的公共链路为：

```text
main::run → RuntimeClient → JSON IPC → DeviceApi → DeviceService → AuthClient → HTTP API
```

首次恢复、共享凭据变更及显式验证时访问 `GET /auth/me`。设备码和心跳不读取账号会话。

| CLI 命令 | JSON 方法 / 适配入口 | 后续调用 |
| --- | --- | --- |
| `identity` | 不走 IPC；`DeviceService::new` | 读取或创建本机 `device.key`，返回身份 |
| `host [--allow ID]` | `Host::start_with_allowed` | 初始化身份 → 启动 Node → 发布 IPC → 启动心跳 |
| `lobby` | 附着或自建 Host；`device.directory` + rc 文本接口 | 账号目录刷新、rc 快照和操作 |
| `register-account --username …` | `auth.register` → `register` | `POST /auth/register` |
| `login --username …` | `auth.login` → `login` | `POST /auth/login`，保存会话并尝试绑定本机 |
| `me` | `auth.me` → 校验后读取当前账号 | `GET /auth/me` |
| `logout` | `auth.logout` → `logout` | `POST /auth/logout` |
| `devices` | `device.list` → `list_devices` | `GET /devices`，聚合分页 |
| `device-code` | `device.code` → `get_device_code` | `POST /devices/challenges` → 本机签名 → `POST /devices/register` |
| `bind-device` | `device.bind` → `bind_device` | 携带账号凭据完成本机挑战并绑定 |
| `show-device <code>` | `device.get` → `device` | `GET /devices/{code}` |
| `rename-device <code> --name …` | `device.rename` → `rename_device` | `PATCH /devices/{code}` |
| `unbind-device <code>` | `device.unbind` → `unbind_device` | `DELETE /devices/{code}/binding` |
| `heartbeat` | `device.heartbeat` → `heartbeat` | 心跳挑战 → 签名 → 心跳提交；Host 每 30 秒另行自动上报 |
| `exec <code> …` | 先 `device.get`，后 `CommandClient::exec` | `embedded::exec` → `rc/term/1`，优先 Node 连接池 |
| `shell <code>` | 先 `device.get`，后 `CommandClient::shell` | `embedded::shell` → 独立 QUIC `rc/term/1` → 远端 PTY |
| `cp <本地路径> <code:path>` 或反向 | 先 `device.get`，后 `CommandClient::copy` | `embedded::copy` → `rc/term/1` 的 Put/Get，优先连接池 |
| `desktop windows <code>` | 先 `device.get`，后 `CommandClient::windows` | Gui 请求，经 `rc/term/1`，优先连接池 |
| `desktop shot <code>` | 先 `device.get`，后 `CommandClient::shot` | Gui 截图请求，经 `rc/term/1`，优先连接池 |
| `desktop ui <code> …` | 先 `device.get`，后 `CommandClient::ui` | 支持 tree、invoke、set-value、click、type、key、scroll、focus |
| `view <code>` | 先 `device.get`，后 `EmbeddedView::run` | Viewer 独立 QUIC `rc/desktop/3` |

`desktop` 是一个顶层命令，其下包含 windows、shot、ui；上述共 18 个公开顶层命令。

远控命令预处理见 [terminal.rs](../apps/aidesk-runtime/src/terminal.rs)：
`prepare` 通过 JSON IPC 将设备码解析为 endpoint_id，`run` 再分发到 rc 适配接口。
桌面子命令见 [desktop.rs](../apps/aidesk-runtime/src/desktop.rs)，
文件路径转换见 [copy.rs](../apps/aidesk-runtime/src/copy.rs)。

### JSON 方法完整清单（15 个）

| 方法 | params | 用途 |
| --- | --- | --- |
| `runtime.info` | `{}` | 本地版本、配置 origin、方法表、自动心跳状态 |
| `device.identity` | `{}` | Host 本地身份，不返回私钥 |
| `auth.register` | `{username,password}` | 注册账号 |
| `auth.login` | `{username,password}` | 登录 |
| `auth.logout` | `{}` | 退出 |
| `auth.restore` | `{}` | 恢复并验证会话，无独立公开 CLI |
| `auth.me` | `{}` | 当前账号 |
| `device.code` | `{}` | 获取本机设备码 |
| `device.bind` | `{}` | 手动绑定本机 |
| `device.list` | `{}` | 账号设备列表 |
| `device.directory` | `{}` | 一起返回 user 与 devices，供 Lobby 使用 |
| `device.get` | `{device_code}` | 设备详情与 endpoint_id |
| `device.rename` | `{device_code,name}` | 重命名 |
| `device.unbind` | `{device_code}` | 解绑 |
| `device.heartbeat` | `{}` | 本机身份签名心跳 |
| `device.heartbeat.status` | `{}` | 自动心跳诊断，无独立公开 CLI |

`runtime.info`、`device.identity`、`device.heartbeat.status` 直接本地读取，不访问账号 HTTP API。
Lobby 目录每 15 秒刷新。Host 自动心跳由唯一后台 worker 执行，正常周期 30 秒，失败退避 5–60 秒；
它直接调用 `DeviceApi::heartbeat_tick`，不绕回本地 IPC。见 [heartbeat.rs](../apps/aidesk-runtime/src/heartbeat.rs)。

## 5. 连接与会话管理，与远控数据的区别

两者属于同一次远控操作的不同部分。

| 分类 | 作用 | 例子 | 当前通道 |
| --- | --- | --- | --- |
| 连接与会话管理 | 准备、管理、结束连接 | 查询路由、获取 proof、允许连接、查询状态、断开 | 本地 Tab IPC → rc Node |
| 远控数据 | 传输实际操作内容与结果 | 命令、终端输入输出、文件字节、图片、画面、鼠标键盘事件 | 独立 TCP 代理 / QUIC 会话 |

鼠标点击虽然是在“控制电脑”，但在这一区分中属于会话数据，不能把“控制请求”理解成所有操作动作。
允许连接等远端协商也有网络交互；本地 Tab IPC 只描述客户端与本地 Node 的管理入口。

Runtime 无需始终和账号下每台设备保持远控会话。平时节点保持运行、等待连接，
并维护心跳、发现等后台通信；曾使用的连接可能暂时保留在连接池中。
“没有活跃远控会话”不等于“完全没有网络连接”。

### desktop shot 的实际链路

```mermaid
sequenceDiagram
    participant CLI as CLI / rc 客户端
    participant IPC as Runtime IPC
    participant DS as DeviceApi / DeviceService
    participant Node as 本地 rc Node
    participant Peer as 远端 rc Node
    CLI->>IPC: JSON device.get(device_code)
    IPC->>DS: 查询设备，内部调用账号 HTTP API
    DS-->>CLI: endpoint_id（经 IPC 返回）
    CLI->>IPC: rc 文本 term-proxy
    IPC->>Node: Node.request
    Node-->>CLI: 本地代理地址与 token（经 IPC 返回）
    CLI->>Node: 另建 loopback TCP：token + endpoint_id + Gui OPEN
    alt 有可用池化 QUIC 连接
        Node->>Peer: 在已有连接上打开双向流
    else 没有可用连接
        Node->>Peer: 建立 rc/term/1 QUIC 连接并打开流
    end
    Peer->>Peer: 授权检查 → serve_gui → 执行截图
    Peer-->>Node: 元数据 / 图片 / 执行结果
    Node-->>CLI: TCP 代理返回结果
    Note over CLI,Node: 本次流结束，底层 QUIC 连接可保留复用
```

它不是调用一个 `RcService.shot()` 方法。实际路径是：

```text
DesktopCommand::run
  → CommandClient::shot → embedded::shot
  → term::cli::gui_call → connect_session
  → try_connect_pooled → 本地 Node 代理
  → open_pooled_term_stream → 复用连接或 dial_fresh
  → 远端 serve_term → term::serve → serve_gui
```

本地代理不可用、旧 Node 不支持代理或显式禁用连接池时，`connect_session` 可回退到客户端独立建立 QUIC。
这不是任意远端授权或执行失败都自动重试的规则。
交互 `shell` 当前直接走 `connect()`，不走上述池化入口。

相关源码：

- [term/cli.rs](../third_party/remote-control/apps/remote-control/src/term/cli.rs)：`gui_call`、`shot`。
- [term/client.rs](../third_party/remote-control/apps/remote-control/src/term/client.rs)：`try_connect_pooled`、`connect_session`、`connect`。
- [node/hosting.rs](../third_party/remote-control/apps/remote-control/src/node/hosting.rs)：`handle_term_proxy_conn`、`open_pooled_term_stream`、`serve_term`、`serve_desktop`。
- [term/host.rs](../third_party/remote-control/apps/remote-control/src/term/host.rs)：`serve_gui`、`serve_shell`、`serve_exec`、`serve_put`、`serve_get`。

## 6. 远控协议与桌面桥接

| 通道 | 协议 | 说明 |
| --- | --- | --- |
| 本地 term-proxy | TCP；token[32] + endpoint_id[32] + term OPEN 帧 | 后续透传 term 帧，与通用 IPC 长度帧不同 |
| 命令 / 终端 / CLI 文件 / 桌面自动化 | QUIC ALPN `rc/term/1`；kind[u8] + length[u32 大端] + payload | OPEN、WAITING、READY、INPUT、OUTPUT、STDERR、EXIT、FILE、DATA、DONE 等 |
| Viewer 桌面 | QUIC ALPN `rc/desktop/3` | 控制流为 length[u32 大端] + type[u8] + body；画面和音频另有数据格式 |
| rc 节点协调 / 管理 | `rc/meet/1` | rc 原生节点协议 |
| Lobby 原生文件功能 | `rc/files/1` | 与 CLI cp 使用的 `rc/term/1` 不同 |

`GuiReq` 虽然序列化成 JSON，但它在 rc term 二进制帧内传输，不是 Runtime JSON IPC 方法。
QUIC 可以直连，也可按网络情况回退 relay；账号服务器不承担远控数据转发。

协议定义：
[term/protocol.rs](../third_party/remote-control/apps/remote-control/src/term/protocol.rs)、
[rc-proto/proto.rs](../third_party/remote-control/crates/rc-proto/src/proto.rs)。

桌面构建还有隐藏入口 `__rc-view`、`__rc-shell`、`audio-agent`，以及仅 macOS 的 `privacy-cover`。
`__rc-view`、`__rc-shell` 使用已准备的 endpoint_id，经本地 Runtime 校验身份，不再查询设备码。
Windows 保留进程内主 Viewer，其它桌面平台采用用户侧子进程模式；终端、分屏等通过 DesktopHost 桥接。
`session_event` 目前是进程内会话状态回调，不是统一的跨进程 JSON 事件订阅接口。
详见 [桌面会话桥接](session-bridge.md)。

## 7. 已完成的边界与后续方向

已完成：Runtime 拥有 IPC；RcService 与 DeviceService 解耦；账号设备命令与设备码解析统一经过 Runtime；
附着 Lobby 复用 Host 服务；桌面窗口与终端使用宿主桥接。

尚未统一：远控业务仍通过 CommandClient / embedded 和 rc 文本接口进入 Node，
还没有完整的 `remote.*` JSON 任务 API、跨进程会话事件订阅和统一任务生命周期。
未来 AIDesk UI 可以继续基于 Runtime 入口逐步收口；目前没有额外 SDK 的实现需求。

本文是源码与讨论总结，不代表各平台所有窗口和双机远控功能均已完成实际验收。
