# DeviceService 设计

设备可以在未登录时获取设备码并保持在线。账号负责管理设备归属。退出账号、会话过期和解绑都不改变本机密钥，也不会停止心跳。

## 启动与获取设备码

```mermaid
flowchart TD
    A[启动 Host] --> B[加载 device.key，仅在文件不存在时创建]
    B --> C[由公钥得到 endpoint_id]
    C --> D[启动设备心跳任务]
    C --> E[启动账号成员刷新任务]
    D --> F[获取设备码]
    F --> G{内存中已有本机设备？}
    G -->|有| H[复用 device_code]
    G -->|无| I[请求设备挑战并用本机私钥签名]
    I --> J[提交签名、名称、平台和版本]
    J --> K[服务端验证并返回原设备码或分配新码]
    K --> H
    H --> L[立即上报心跳，成功后每 30 秒续期]
    E --> M[读取共享会话，有效时查询设备列表]
    M --> N[更新远控节点的临时账号成员集合]
```

单独执行 `identity` 只初始化本地身份。CLI 和附着到已有 Host 的大厅共用 Host 的服务实例和心跳任务。

同一服务端按公钥识别设备。客户端校验返回的 `endpoint_id` 与本机一致后才接受设备码。设备码是保留前导零的 10 位数字字符串，例如 `0123456789`，仅用于定位设备。绑定和心跳都需要通过独立的签名挑战，私钥始终留在本机。

## 接口与业务流程

下表列出 Rust 接口的业务参数和成功返回值，省略外层 `Result`。IPC 数据格式见 [Runtime IPC](../apps/aidesk-runtime/IPC.md)。

| 接口 | 输入 | 输出 | 处理流程 |
| --- | --- | --- | --- |
| `new` / `with_data_dir` | HTTP 客户端、会话存储，后者另传数据目录 | `DeviceService` | 加载或创建密钥，不访问网络 |
| `local_device_info` | 无 | `LocalDeviceInfo` | 返回本机公钥标识和密钥路径 |
| `get_device_code` | 无 | `String` | 复用本机设备码，首次调用时完成设备挑战 |
| `local_device` | 无 | `Option<&Device>` | 返回最近确认的本机设备，尚未注册时为空 |
| `register` | 用户名、密码 | `User` | 创建账号，不自动登录或绑定 |
| `login` | 用户名、密码 | `LoginResult` | 验证账号，保存会话，再尝试绑定本机一次 |
| `bind_device` | 无 | `Device` | 确认设备码，携带会话完成账号绑定挑战，核对设备码 |
| `restore_session` | 无 | `Option<&User>` | 显式读取并验证保存的会话，不触发绑定 |
| `sync_session` | 无 | `Option<&User>` | 检查共享凭据和过期时间，首次加载或令牌变更时调用 `/auth/me` |
| `current_user` | 无 | `Option<&User>` | 读取内存中的用户，不发起请求 |
| `logout` | 无 | `()` | 撤销当前令牌并清理本地会话，保留设备绑定 |
| `list_devices` | 无 | `Vec<Device>` | 按页获取账号全部设备，用 `endpoint_id` 标记 `is_current` |
| `device` | 设备码 | `Device` | 查询当前账号下的指定设备 |
| `rename_device` | 设备码、新名称 | `Device` | 更新服务端名称，目标为本机时同步内存名称 |
| `unbind_device` | 设备码 | `()` | 删除账号关联，保留设备身份和在线状态 |
| `heartbeat` | 无 | `Device` | 获取本机设备码，签署心跳挑战并提交，服务端更新 `last_seen_at` |

### 登录与绑定

主动登录前若已有有效会话，须先退出。登录成功后，客户端先保存会话，再绑定设备。服务端允许同一账号重复绑定同一设备，另一账号已绑定时返回 HTTP 409。

例如，登录成功但设备归属冲突时，`auth.login` 的结果包含以下字段。

```json
{
  "user": { "id": "10001", "username": "alice" },
  "device_bound": false,
  "binding_error": { "code": "conflict", "status": 409 }
}
```

示例省略了其他用户资料和错误描述。UI 可显示已登录状态，并提示用户解决归属冲突后执行 `bind-device`。绑定成功时 `device_bound` 为 `true`，`binding_error` 为 `null`。IPC 不返回令牌。

解绑后，重启、恢复会话、刷新列表和发送心跳都不会重新绑定。只有用户再次主动登录或显式调用 `bind_device` 才会尝试绑定。

### 在线状态与远控成员

- Host 成功上报心跳后等待 30 秒再上报。服务端以最近 90 秒内是否收到有效心跳判断在线，单独注册不会使设备上线。
- Host 启动时另行刷新账号成员，之后每 30 秒刷新一次。只有确认本机在账号设备列表中时，才把同账号其他设备的公钥标识交给远控节点。
- 退出、解绑或后台无法验证成员关系时，清空临时成员集合。账号成员身份和在线状态都不能替代远控授权。

## 状态归属与异常处理

| 数据 | 保存位置 | 生命周期 |
| --- | --- | --- |
| `device.key` | 本机数据目录 | 跨重启、登录、退出和解绑复用。文件损坏或不可读时报错，禁止静默覆盖 |
| 账号会话 | 默认 `<data-dir>/sessions/<origin 的 SHA-256>.json`，明文，仅限所有者。可选[系统凭据存储](../apps/aidesk-runtime/README.md#session-storage) | 保存令牌、过期时间和用户资料，不保存密码 |
| 本机设备与心跳诊断 | 进程内存 | 重启后重新获取。服务端找不到设备时清除本机设备信息，下次用原密钥重新注册 |
| 设备码、绑定关系、最后心跳时间 | 服务端 | 服务端维护，客户端不写绑定标记文件，也不长期缓存账号设备列表 |

心跳遇到网络错误、限流或服务端临时故障时，依次等待 5、10、20、40、60 秒重试，之后最多等待 60 秒。服务繁忙时等待 5 秒。成功后恢复正常周期。

账号会话过期或账号接口返回 401 时清理凭据。普通网络错误保留凭据，退出请求失败时可重试撤销。登录后若本机会话保存失败，客户端尝试撤销刚创建的服务端令牌并返回错误。

## 代码入口

- [DeviceService](../crates/aidesk-device/src/service.rs) 管理本机身份、会话和业务流程。
- [AuthClient](../crates/aidesk-device/src/client.rs) 负责 HTTP、挑战提交、响应校验和分页。[DeviceIdentity](../crates/aidesk-device/src/identity.rs) 负责密钥和签名。
- [DeviceApi](../apps/aidesk-runtime/src/device_api.rs) 处理 IPC 和成员同步。[Host](../apps/aidesk-runtime/src/host.rs) 管理后台任务，[Heartbeat](../apps/aidesk-runtime/src/heartbeat.rs) 调度心跳。
- [服务端设备协议](../apps/aidesk-server/DEVICES.md) 定义挑战消息、设备码、绑定和在线状态。
