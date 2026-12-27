# Runtime 本地 IPC

手动运行 `adrt host` 后提供本接口。账号、设备请求由 Runtime 的
DeviceService 处理，远控请求仍交给 RcService；rc 不依赖这套账号协议。

账号设备 CLI 和远控设备码解析也使用此接口，不再自行访问账号 HTTP 服务。
大厅和业务命令必须连接同一数据目录下已运行的 host；`--server`、`--no-proxy`
只在启动宿主时生效，业务命令使用 `runtime.info` 返回的宿主配置。
客户端发现宿主不会读取私钥内容或创建新身份；身份初始化仍由 `identity` 和宿主启动负责。
桌面窗口仍在用户桌面侧创建，此接口不要求 Host 启动 Viewer 进程。

## 连接与帧格式

1. 在目标 Runtime 的数据目录读取 `node-ipc.json`，包含 `address`、`token` 和 `endpoint_id`。
2. 检查地址为回环地址、endpoint ID 与预期的本机身份一致，再建立 TCP 连接。
3. 写入 32 字节原始 token，随后写入 4 字节大端无符号请求长度及 UTF-8 请求。
4. 读取 4 字节大端响应长度及 UTF-8 响应，一般每次连接处理一个请求。`ai.connect` 握手成功后可在该连接上持续收发帧。

请求最多 64 KiB，响应最多 4 MiB。Unix 发现文件权限为 0600。
认证失败、非法长度及不受支持的旧 rc 命令直接关闭连接，不返回错误详情。
不要将发现文件、token、登录密码或原始请求写入日志。

rc 的制表符请求及原有超时规则不变。以 `{` 开头（允许前导空白）的请求进入
Runtime JSON API，使用独立的 API 版本号；rc 的 `ipc-version` 仍表示 rc 协议版本。

## AI 持续连接

本节描述已实现的协议 1。规划中的 [AIService V2 接口](../../docs/ai-service/api.md) 和 [结构化同步报文](../../docs/ai-service/streaming.md) 单独维护。

本地使用相同的 token 和大端长度前缀，仅在连接开始时发送一次 token。客户端先检查 `runtime.info.methods` 是否包含 `ai.connect`。示例中每行代表一帧，依次为握手、握手响应、订阅、取消订阅。

```jsonl
{"version":1,"id":"open","method":"ai.connect","params":{"protocol":1}}
{"type":"response","id":"open","result":{"protocol":1}}
{"type":"request","id":"s1","method":"ai.subscribe","params":{"project_id":"p","session_id":"s","after_seq":0}}
{"type":"request","id":"u1","method":"ai.unsubscribe","params":{"subscription_id":"s1"}}
```

- 远程访问在握手参数中传 `device_code` 和可选的 `expected_endpoint_id`。响应的 `result.endpoint_id` 为已核对的远端身份。后续帧固定使用这个目标。
- 每个请求用独立的字符串 `id`。响应使用 `type=response`，携带原 `id` 和 `result` 或 `error`。连接接受下方的 `ai.*` 业务方法。请求上限 64 KiB，服务端每帧上限 4 MiB。
- 订阅 ID 等于该请求 ID。首次响应包含 `ai.status` 快照和 `subscription_id`。推送帧包含 `subscription_id`。`type=event` 携带 `event`，`type=status` 携带状态或配置变化后的 `status`，`type=error` 携带订阅错误 `error` 和 `id`。同一连接可以有多个订阅，响应和推送可交错。
- `after_seq` 传最后已处理的事件序号，默认 0。超过当前末尾返回 `invalid_params`。重连后从该游标续订，不要用状态快照的 `last_seq` 替代已处理游标。订阅和取消任务相互独立。
- 客户端每 15 秒发送 `{"type":"ping"}`，服务端返回 `{"type":"pong"}`。连续 45 秒未收到完整帧时断开。旧版客户端仍可调用 `ai.events`。

## JSON 请求与响应

```json
{"version":1,"id":"devices-1","method":"device.list","params":{}}
```

`version` 必须为整数 1，`id` 必须为 1～128 字节的字符串，`params` 默认为空对象。
未知顶层字段、未知参数、错误参数类型均会被拒绝。

成功响应只有 `result`，失败响应只有 `error`，均返回当前 API 版本和请求 ID：

```json
{"version":1,"id":"devices-1","result":[]}
```

```json
{"version":1,"id":"devices-1","error":{"code":"not_authenticated","message":"Login is required"}}
```

无法提取有效 ID 时，错误响应的 `id` 为 `null`。服务端 HTTP 错误另带 `status`，
不会透传服务端原始错误内容。设备码和服务端记录 ID 始终为字符串，保留前导零。

## 方法

| 方法 | params | result |
| --- | --- | --- |
| `runtime.status` | `{}` | 内存快照 `{ version, endpoint_id, device_code?, user?, heartbeat, node_running }`。版本为 Host 程序版本，未知设备码和用户为 null，不触发网络或读取凭据 |
| `runtime.info` | `{}` | API 版本、Runtime 版本、账号服务 origin、endpoint ID、支持的方法列表 |
| `runtime.stop` | `{}` | `null`，通知当前 Host 正常关闭，已受理的写入继续完成。仅在明确要求停止时调用 |
| `device.identity` | `{}` | 本机 `endpoint_id`、`key_path`，不含私钥 |
| `auth.register` | `username`, `password` | 用户资料；注册后不会自动登录 |
| `auth.login` | `username`, `password` | 返回 `user`、`device_bound` 和可空的 `binding_error`，已有会话时要求先退出 |
| `auth.restore` | `{}` | `{ "authenticated": true/false, "user": 用户资料或 null }` |
| `auth.me` | `{}` | 经账号服务验证的当前用户资料 |
| `auth.logout` | `{}` | `null`；撤销当前会话并清理本地凭据 |
| `device.code` | `{}` | 无需登录，返回 `{ "device_code": "0123456789" }` |
| `device.bind` | `{}` | 需要登录，绑定本机并返回设备资料 |
| `device.list` | `{}` | 当前账号完整设备列表，自动获取所有分页，`is_current` 标识本机 |
| `device.directory` | `{}` | `{ "user": 用户资料, "devices": 完整设备列表 }`，同一请求内读取，用于 lobby 账号设备目录 |
| `device.get` | `device_code` | 设备资料 |
| `device.rename` | `device_code`, `name` | 更新后的设备资料 |
| `device.unbind` | `device_code` | `null`；解除账号绑定 |
| `device.heartbeat` | `{}` | 使用本机身份签名发送一次心跳，返回设备资料 |
| `device.heartbeat.status` | `{}` | 自动心跳的 `state`、`device_code`、`last_success_at`（Unix 秒或 null）、`error`（错误码或 null），无需登录 |
| `project.open` | `path` | 新登记或已存在的项目 |
| `project.list` | `{}` | 项目数组 |
| `project.get` | `project_id` | 项目 |
| `project.rename` | `project_id`, `name` | 更新后的项目 |
| `project.remove` | `project_id` | `null`，隐藏项目 |
| `project.session.create` | `project_id`, `title?` | AI 会话摘要 |
| `project.session.list` | `project_id` | AI 会话摘要数组 |
| `project.session.get` | `project_id`, `session_id` | AI 会话摘要 |
| `project.session.rename` | `project_id`, `session_id`, `title` | 更新后的摘要 |
| `project.session.remove` | `project_id`, `session_id` | `null`，隐藏会话 |
| `ai.providers` | `{}` | 目标机可用的提供方、版本、能力和登录探测状态 |
| `ai.models` | `provider`, `refresh?` | `{provider,models,source,cached}`，每个模型包含推理档位 |
| `ai.configure` | `project_id`, `session_id`, `model?`, `reasoning_effort?` | 返回更新后的会话默认值，显式传 `null` 可清除对应项 |
| `ai.send` | `project_id`, `session_id`, `turn_id` UUID, `text`, `provider?`, `model?`, `reasoning_effort?` | `{turn_id,provider,state}`，首次发送必须指定 `codex` 或 `claude_code` |
| `ai.status` | `project_id`, `session_id` | `{provider,model,reasoning_effort,active_turn_id,last_turn_id,state,last_seq,error_code}` |
| `ai.events` | `project_id`, `session_id`, `after_seq?`, `wait_ms?`, `limit?` | `{events,next_seq,has_more}`，默认从 0 开始、不等待、最多 100 条，最大等待 5000 毫秒和 500 条 |
| `ai.cancel` | `project_id`, `session_id`, `turn_id` | `{turn_id,provider,state}`，重复取消同一轮不会影响后续轮次 |

`ai.*` 与项目方法共享设备路由字段，另需 [AI 授权](README.md#远程访问)。请求 `id` 仅用于匹配响应。每次新发送使用新的 `turn_id`，同会话、同轮次、同内容的重试返回原状态，输入冲突返回 `conflict`。已受理的错误通过终态事件和状态接口返回。详见 [AIService 事件和错误码](../../docs/ai-service.md)。

所有 `project.*` 方法默认操作本机，附加 `device_code` 字符串可指定远程设备。远程请求可附加 `expected_endpoint_id`，身份不符返回 `conflict`。路径由目标 Host 解析，必须为绝对目录路径。目录不可用或创建会话时无法写入项目的 `.ai/sessions` 目录返回 `path_unavailable`，SQLite 索引读写或旧数据导入失败返回 `project_store_error`。会话接口只返回元数据。数据结构及调用示例见 [ProjectService](../../docs/project-service.md)。

`device.code` 和 `device.bind` 的平台和 Runtime 版本由本机生成，不接受外部密钥或 endpoint ID。
签名接口只允许 DeviceService 的设备挑战流程，不提供通用签名。
账号列表、详情、重命名、解绑和 `device.bind` 要求有效会话；设备注册、设备心跳和诊断不要求登录。
`device.heartbeat` 只发送一次。拥有节点的 Runtime 启动后自动注册并立即发送设备心跳，
成功后每 30 秒续期；临时错误按 5、10、20、40、60 秒退避重试，繁忙时 5 秒重试。
自动调度随 host 停止而结束，附着大厅不另起任务。
主动登录时尝试绑定本机，冲突时保留登录状态，可显式调用 `device.bind` 重试。
Host 每 30 秒独立刷新账号成员关系，恢复会话和心跳不会触发绑定。
`runtime.info` 的 `heartbeat` 字段返回心跳诊断。正常状态包括 `starting`、`online`、
`busy`、`retrying`、`error`、`stopped`，不再以账号登录或绑定状态决定设备在线状态。
`online` 表示最近一次自动心跳成功，设备当前在线状态应以服务端设备列表为准。
`device_code` 和 `last_success_at` 在临时失败时保留，退出登录或解绑不会清空它们。
账号成员关系、重命名和解绑均不修改 rc 的控制授权、信任列表或现有远控会话。
有效会话且本机已绑定时，完整设备目录会同步为 RcService 的临时账号成员识别集合，
用于节点互认、路由和正常的控制确认；不创建免确认授权。未认证或本机未绑定时清除此集合。

## 会话、并发与错误

账号地址和代理设置取启动 host 时的 `--server`、`--no-proxy` 配置。
每个请求不接受自定义服务地址；先调用 `runtime.info` 核对连接到的 Runtime 配置。
退出大厅不会停止 Host。Host 重启后请重新打开大厅。

Host 默认按数据目录和账号服务 origin 隔离文件会话。`host --session-store keyring` 沿用按 origin 共享的系统凭据。详见[会话存储](README.md#session-storage)。每次账号操作
检查共享凭据和过期时间。凭据变更、`auth.restore` 和 `auth.me` 会调用服务端验证，账号 API 返回 401 时清除会话。IPC 不返回 access token。
本机身份与登录账号无关，退出或解绑不会删除私钥。

账号／设备操作串行执行，遇到正在处理的操作时立即返回 `busy`，不排队执行写操作。
前台请求会等待已接受的自动心跳完成，后台任务遇到服务繁忙时跳过，不抢占前台操作。
本机身份、Runtime 信息、心跳诊断及旧 rc 请求不受此锁影响。正常停止等待已接收的账号／设备请求完成，
不在会话保存或设备写入中途取消；旧 rc 长轮询会在停止时结束等待。

本仓库 IPC 客户端对 JSON 响应等待 60 秒，HTTP 请求仍沿用 AuthClient 的单次请求超时。
凭据授权提示或多页查询可能更久。连接断开／超时不表示操作没有执行，写操作不可自动重试；
`id` 仅用于关联响应，不提供幂等去重。先查询状态，再决定是否重试。

错误码：`invalid_request`、`unsupported_version`、`method_not_found`、`invalid_params`、
`not_authenticated`、`already_authenticated`、`busy`、`credential_store_error`、`identity_error`、
`network_error`、`protocol_error`、`configuration_error`、`forbidden`、`not_found`、`conflict`、
`rate_limited`、`server_error`、`response_too_large`。

## Python 连接示例

下面的代码只输出设备响应，不输出发现文件中的 token。`expected_endpoint` 应来自
AIDesk 已确认的本机身份。响应长度按字节计算，不按字符计算。

```python
import ipaddress
import json
import socket
import struct
from pathlib import Path


def call(data_dir, expected_endpoint, method, params=None):
    info = json.loads((Path(data_dir) / "node-ipc.json").read_text())
    host, port = info["address"].rsplit(":", 1)
    if not ipaddress.ip_address(host).is_loopback:
        raise ValueError("IPC address must be loopback")
    if info["endpoint_id"] != expected_endpoint:
        raise ValueError("IPC identity mismatch")
    request = json.dumps({
        "version": 1, "id": "aidesk-1", "method": method,
        "params": {} if params is None else params,
    }).encode("utf-8")
    if len(request) > 64 * 1024:
        raise ValueError("IPC request too large")
    with socket.create_connection((host, int(port)), timeout=10) as conn:
        conn.settimeout(60)
        conn.sendall(bytes(info["token"]) + struct.pack(">I", len(request)) + request)

        def read_exact(size):
            data = bytearray()
            while len(data) < size:
                chunk = conn.recv(size - len(data))
                if not chunk:
                    raise ConnectionError("IPC closed")
                data.extend(chunk)
            return data

        size = struct.unpack(">I", read_exact(4))[0]
        if size > 4 * 1024 * 1024:
            raise ValueError("IPC response too large")
        response = json.loads(read_exact(size))
        if response["version"] != 1 or response["id"] != "aidesk-1":
            raise ValueError("IPC response mismatch")
        return response


# call("/path/to/.aidesk", expected_endpoint, "runtime.info")
# call("/path/to/.aidesk", expected_endpoint, "device.list")
```
