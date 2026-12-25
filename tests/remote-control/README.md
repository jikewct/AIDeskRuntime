# remote-control 兼容性测试

独立 Cargo 测试包，直接依赖 rc 公共库，使用根 workspace 的 Cargo.lock 和 vendor 补丁。
此处验证 AIDesk 所需的第三方接口及行为，业务逻辑测试保留在对应业务 crate 中。

运行全部 rc 兼容性测试。

```bash
cargo test -p aidesk-remote-control-tests --locked
```

运行首个协议测试。

```bash
cargo test -p aidesk-remote-control-tests --test rc_protocol --locked
```

`rc_protocol` 使用固定字节样本，验证 Ping、Pong 的长度前缀、消息类型和
64 位时间戳的大端字节序，并验证不完整 payload 被拒绝。
固定样本用于发现编码器与解码器一起变化时的兼容性变化。
若上游有意变更协议，应确认影响后再更新样本。

协议测试不使用网络、文件或后台进程。

第二步测试使用两个真实 Endpoint，仅绑定 IPv4 回环地址和随机端口，禁用 relay。
它验证 rc transport_config、connect_with_fallback 的首轮连接、双方身份，
以及同一双向流上两轮 Ping/Pong 的发送和 read_msg/read_msg_into 读取。
Endpoint 启动、消息交互和关闭均有超时，交互失败后也会尝试关闭 Endpoint。
它不读取真实设备配置，也不启动 rc 子进程。

```bash
cargo test -p aidesk-remote-control-tests --test rc_endpoint --locked
```

此测试需要运行环境允许绑定本地 UDP socket。
Endpoint 测试尚不验证错误身份拒绝或跨网连接。

第三步通过 rc 应用新增的 library target 直接调用 Node，不启动 rc 子进程。

```bash
cargo test -p aidesk-remote-control-tests --test rc_node_lifecycle --locked
```

生命周期测试使用临时设备目录，关闭公共 relay 和 LAN 发现，验证以下行为。

- Node 启动后存在监听 socket，并可响应直接调用的 version 请求。
- 持久化私钥对应的公钥与 Node 身份一致。
- 相同设备身份的第二个实例被身份锁拒绝，原实例继续响应。
- stop 关闭 Endpoint 并释放身份锁，旧 handle 仍存在时也能以同一身份重启。
- 损坏密钥被拒绝且不被覆盖，修复测试密钥后可以重新启动。

启动和关闭均设置超时。此测试调用 Node::start/stop，尚未覆盖 run_headless 的
系统退出信号、本机 IPC 注册或服务交接流程。节点使用 rc 默认监听策略，
不限定回环地址；测试关闭 LAN 发现和公共 relay，也不配置其他设备。

为公开这些接口，submodule 中将原应用入口实现移到 lib.rs，二进制入口转调 run_cli，
导出 Node、NodeOptions，并修正 macOS 非 desktop 构建的条件编译。
这些 fork 改动需要提交到 rc fork，再更新父仓库的 submodule 指针，才能在新 clone 中复现。

第四步验证两个真实 Node 的设备发现以外的连接流程，无须修改 rc 源码。

```bash
cargo test -p aidesk-remote-control-tests --test rc_node_connection --locked
```

- 分别启动使用独立密钥、名称和临时目录的 controller 与 host。
- host 生成真实连接码，controller 导入连接码，通过 MeetHi/MeetWelcome 交换身份和设备信息。
- 双方快照均须显示对方 ID、远端设备名、版本和直连在线状态。
- 临时连接不自动成为已保存设备，双方 devices.txt 均不记录该对端。
- host 正常停止后，controller 检测离线并继续响应本地查询。

测试保留 host 发出的身份和 token，仅将连接码的地址候选限制为 IPv4。
由于 rc 主动过滤回环候选，本步要求本机存在 rc 可公布的非回环 IPv4 网卡地址，
不满足时明确失败。它通过本机网卡地址连接同一机器的另一 Node，
关闭公共 relay 和 LAN 发现，不需要公网可达或第二台物理设备。
连接和离线等待均有截止时间，失败后也停止两端并清理临时文件。
本步覆盖 Node 的 Meet 协议请求响应，尚未覆盖终端执行、文件传输或通用 AIDesk RPC。

根 workspace 的 default-members 排除此包，普通 cargo test 不运行这些测试。
显式 cargo test --workspace 会包含此包。rc 升级、vendor 补丁或依赖更新时应运行本包。
