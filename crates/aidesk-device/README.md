# AIDesk 设备客户端

[DeviceService 设计](../../docs/device-service.md) 介绍启动流程、接口输入输出、状态归属与异常处理。

第三阶段提供账号 HTTP 客户端和 DeviceService，供 Runtime 及后续 UI 接入。
DeviceService 拥有本机设备身份，负责初始化、持久化、公钥获取和签名，不依赖 aidesk-rc。
Runtime 将这份身份转换为 RcService 自己的 `NodeIdentity` 启动配置；DeviceService 与 RcService 互不依赖。

| 接口 | 职责 |
| --- | --- |
| `AuthClient` / `ClientConfig` | 注册、登录、退出、当前用户和设备 HTTP API；超时、响应检查与错误分类 |
| `DeviceService` | 本机身份、会话恢复、设备注册、自动分页查询、详情、重命名、解绑和独立心跳 |
| `SessionStore` | 按服务端 origin 隔离会话，可注入存储实现 |
| `MemorySessionStore` | 进程内会话存储，适合测试或不持久化的宿主 |
| `FileSessionStore` | Runtime 默认使用，按数据目录和服务端 origin 隔离的明文文件 |
| `KeyringSessionStore` | `native-keyring` feature 启用的系统凭据存储，由 Host 显式选择 |
| `DeviceIdentity` | 兼容 rc 的原始 32 字节密钥、原子初始化、获取 EndpointId、签署设备挑战 |
| `LocalDeviceInfo` | 本机 EndpointId 与密钥文件位置，不包含私钥内容 |

AuthClient 无全局会话状态；DeviceService 持有当前会话，修改状态的方法需要 `&mut self`。
宿主应统一管理服务实例，避免多个实例同时覆盖同一 origin 的持久会话。
库默认不启用系统凭据功能；Runtime 在依赖中启用该功能。

## Runtime CLI

先按 [服务端说明](../../apps/aidesk-server/README.md) 启动账号服务，再从仓库根目录执行：

```bash
export AIDESK_SERVER_URL='http://127.0.0.1:8080'
# 先在独立终端运行并保持 host，再执行下面的账号设备命令
cargo run -p aidesk-runtime --locked -- host
# 另一个终端：
cargo run -p aidesk-runtime --locked -- register-account --username alice
cargo run -p aidesk-runtime --locked -- login --username alice
cargo run -p aidesk-runtime --locked -- me
cargo run -p aidesk-runtime --locked -- identity
cargo run -p aidesk-runtime --locked -- device-code
cargo run -p aidesk-runtime --locked -- devices
cargo run -p aidesk-runtime --locked -- show-device 0123456789
cargo run -p aidesk-runtime --locked -- rename-device 0123456789 --name '开发电脑'
cargo run -p aidesk-runtime --locked -- unbind-device 0123456789
cargo run -p aidesk-runtime --locked -- logout
```

注册账号不会自动登录。密码在终端隐藏输入；CLI 不输出 token。
注册密码要求 12～128 个字符，最多 512 字节；客户端会在请求前检查用户名和密码格式，直接提示不符合的要求。
启动 host／大厅时，`--server` 可以覆盖环境变量，默认 `http://127.0.0.1:8080`。
账号设备 CLI 与远控设备码查询均走同一数据目录下的 Host API，使用 Host 的地址、代理和凭据，
不再创建独立 DeviceService。Host 未启动时直接报错；`identity` 仍可独立离线运行。
服务地址必须是 HTTP(S) origin，不支持路径前缀、URL 内嵌凭据或查询参数。
环境变量只对当前终端及其子进程生效，新终端需重新设置，或每次显式传入 `--server`。
登录和注册前会显示实际服务地址；若需绕过本机代理，使用 `--no-proxy`，例如：

```bash
./target/debug/aidesk-runtime --server http://47.122.109.66:8080 --no-proxy host
# 另一个终端
./target/debug/aidesk-runtime login --username alice
```

示例设备码需要替换为注册接口返回的实际数字码。

Runtime 启动时调用 `DeviceService::new(...).await`，首次创建、以后加载本机密钥；`identity` 命令可离线查看身份。
默认使用当前用户主目录下 `~/.aidesk/aidesk/device.key`，CLI 支持 `--data-dir` / AIDESK_DATA_DIR。
库宿主可使用 `DeviceService::with_data_dir(client, store, path).await` 指定目录，测试应使用临时目录。
`get_device_code()` 使用本机密钥获取设备码，进程内复用，不读取账号凭据。
`heartbeat()` 在首次使用时自动获取设备码，未登录或解绑后仍可上报。Host 每 30 秒调度一次。
`login()` 保存会话后尝试绑定本机。调用方读取 `LoginResult.binding` 判断绑定结果，失败可用 `bind_device()` 重试。
`restore_session()` 只验证会话。重启、查询目录和上报心跳都不会自动重新绑定。
`list_devices()` 按需读取所有分页，账号设备列表不在服务中缓存。
初始化采用临时文件完整写入后原子发布且不覆盖已有文件；并发启动复用同一密钥，损坏或不可读时不重建。
身份不随账号、服务地址、退出和解绑变化；新目录代表新身份。
注册和心跳先请求 v2 设备挑战，核对固定协议域、设备码（心跳）、公钥与挑战 ID 后签名，不上传私钥。账号绑定使用带账号上下文的 v1 挑战，二者不能混用。
Runtime Node 通过 `LocalDeviceInfo.key_path` 复用同一身份。
完整命令及默认路径见 [Runtime 说明](../../apps/aidesk-runtime/README.md)。

## 会话与错误处理

`FileSessionStore::new(&data_dir)` 在 `sessions` 子目录按规范化服务地址的 SHA-256 分文件保存会话。令牌为明文，请使用私有数据目录。保存时写临时文件后原子替换，读取失败不会切换到其他存储。损坏的会话可通过显式退出清除本地记录。

`host --session-store keyring` 在 macOS 使用 Keychain，Windows 使用系统凭据管理器，Linux 使用 Secret Service。Linux 构建启用该功能时需要 libdbus 开发依赖，选择 Keyring 模式运行时需要可用的 D-Bus / Secret Service 会话。两种模式都只保存令牌、过期时间与用户资料，不保存密码或设备私钥。详见 [Runtime 会话存储](../../apps/aidesk-runtime/README.md#session-storage)。

恢复会话先检查本地过期时间，再通过 `/auth/me` 验证。账号 API 返回 401 时清理会话；
普通 API 错误不会清除有效登录。登录前需要先退出已有会话，避免静默切换账号。
退出成功后清理本地会话；网络故障时保留凭据，便于重试服务端撤销。
登录后凭据保存失败会尝试撤销刚创建的服务端会话。
长期运行的宿主可用 `sync_session()` 检查共享凭据，仅在凭据变化时请求验证。
`server_origin()` 返回当前账号服务的规范化 origin。Runtime 通过 [本地 IPC](../../apps/aidesk-runtime/IPC.md) 暴露账号和设备接口。

HTTP 请求默认 15 秒超时，不自动重试或跟随重定向，响应最多 1 MiB。
支持 HTTPS，使用 Mozilla 信任根；使用环境代理，可通过 ClientConfig 关闭。
本机联调可用 HTTP，公网账号服务应配置 HTTPS。

## 验证

```bash
# 本地模拟 HTTP 服务，无数据库、系统凭据或公网依赖
cargo test -p aidesk-device --locked
# 编译 Runtime 使用的系统凭据实现
cargo check -p aidesk-runtime --all-targets --locked
# 专用 MySQL 实例，连接串与 CREATE/DROP DATABASE 权限见服务端说明
cargo test -p aidesk-server --test device_client_mysql --locked -- --ignored
```

HTTP 测试覆盖会话恢复、分页、401 清理、挑战上下文检查、密钥不变、凭据保存失败撤销、
地址校验、重定向与超时。MySQL 集成测试进一步覆盖真实注册、登录、设备注册与稳定数字码、
查询、重命名、解绑、跨账号归属、禁用和过期会话。
自动测试使用内存存储或临时数据目录，不读写用户系统凭据。
第四阶段的 [网页管理后台](../../apps/aidesk-server/ADMIN.md) 已提供用户与设备列表。
第五阶段已增加 `DeviceService::heartbeat` 和 Runtime `heartbeat` 命令，见 [使用说明](../../deploy/README.md#心跳使用)。
远程连接授权仍由 rc 管理，账号设备关系不会自动授予控制权限。
