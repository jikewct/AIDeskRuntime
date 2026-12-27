# AIDeskRuntime

AIDesk 的 Rust workspace，包含设备端 Runtime、账号后台和中继应用。
已完成工程骨架、rc 库依赖接入、账号与设备服务，以及客户端 DeviceService。
Runtime 已接入账号、设备管理 CLI、前台通信节点 `host`、`exec`/`shell`、文件复制 `cp`、`desktop` 操作和可选的原生 `view` 查看器与 `lobby` 大厅；服务端提供 [网页管理后台](apps/aidesk-server/ADMIN.md)。`aidesk-relay` 直接复用 rc-relay，见 [中继说明](apps/aidesk-relay/README.md)。
第五阶段已接入设备签名心跳，并提供 [Docker Compose 一键部署与验收](deploy/README.md)。

| 路径 | 用途 |
| --- | --- |
| `apps/aidesk-runtime` | 设备端 Runtime 入口，见 [ProjectService 设计](docs/project-service.md)、[AIService 现状](docs/ai-service.md) 和 [V2 接口草案](docs/ai-service/README.md) |
| `apps/aidesk-server` | MySQL 账号与设备服务，详见 [服务说明](apps/aidesk-server/README.md) 及 [设备接口](apps/aidesk-server/DEVICES.md) |
| `apps/aidesk-relay` | 直接转调 rc-relay CLI 的中继入口 |
| `crates/aidesk-rc` | RcService，使用 DeviceService 身份管理嵌入式 Node 启停 |
| `crates/aidesk-device` | HTTP 账号客户端、DeviceService 和会话存储，详见 [DeviceService 设计](docs/device-service.md) 和 [客户端说明](crates/aidesk-device/README.md) |
| `tests/remote-control` | 独立 rc 兼容性测试包，其他第三方测试按项目另建目录 |
| `third_party/remote-control` | rc fork 的 submodule，保留独立 workspace |

## 获取与构建

```bash
git clone --recurse-submodules <AIDeskRuntime 仓库地址>
cd AIDeskRuntime
git -C third_party/remote-control apply ../../scripts/rc-project-service.patch
git -C third_party/remote-control apply ../../scripts/rc-account-access.patch
cargo build --workspace --locked
```

当前锁定的 rc 提交需要[项目与大厅补丁](scripts/rc-project-service.patch)和[同账号授权补丁](scripts/rc-account-access.patch)。每个补丁只应用一次。之前已应用项目补丁的工作区只需应用第二个补丁。

```bash
git submodule update --init --recursive
git -C third_party/remote-control apply ../../scripts/rc-project-service.patch
git -C third_party/remote-control apply ../../scripts/rc-account-access.patch
cargo check --workspace --all-targets --locked
cargo fmt -p aidesk-device -p aidesk-rc -p aidesk-runtime -p aidesk-server -p aidesk-relay -p aidesk-remote-control-tests -- --check
```

构建使用本仓库的 Cargo.lock 和 target 目录，无须相邻目录的 rc checkout，
也不会启动 rc 进程。首次构建需要下载 Cargo 依赖。
开发和测试构建默认关闭调试符号以减少磁盘占用，仍保留增量编译和调试断言。
需要断点和变量调试时，可临时使用 `CARGO_PROFILE_DEV_DEBUG=2 cargo build -p aidesk-runtime`，
测试调试对应 `CARGO_PROFILE_TEST_DEBUG=2 cargo test`。调整配置不会自动清除已有构建缓存。
格式检查显式指定本项目的包，避免 cargo fmt --all 递归检查 path 依赖中的上游源码。

## 测试范围

```bash
# 默认应用和业务库，不包含第三方兼容性测试包
cargo test --locked
# 独立运行 rc 兼容性测试
cargo test -p aidesk-remote-control-tests --locked
# 所有 workspace 成员
cargo test --workspace --locked
```

首个测试验证 rc Ping/Pong 的固定协议字节及截断输入处理，详见 [测试说明](tests/remote-control/README.md)。
第二步使用本机回环 Endpoint 验证真实 QUIC 建连、双方身份和 rc 消息往返，无公网 relay 依赖。
第三步直接调用 rc 的 Node 库接口，验证启停、身份锁、同身份重启和损坏密钥处理。
第四步通过真实连接码验证双 Node 的 Meet 信息交换、临时设备不落盘及对端离线检测，
需要本机存在 rc 可公布的非回环 IPv4 网卡地址。

## rc 版本管理

submodule 来源为 https://github.com/jikewct/remote-control.git，初始固定提交为
`715d07e04d670ad345625e9e109559986c1a08ab`，对应 rc 1.5.0。
实际使用的版本以 Git 记录的 submodule 提交为准，不自动跟随分支更新。

根 Cargo.toml 显式配置当前依赖图所需的六项 vendor 补丁。
winit 的 vendor 补丁用于可选的 `desktop` 构建；默认仍为 headless host。
rc 自身的 profile 和 .cargo/config.toml 不会自动应用于本 workspace，后续按目标平台接入。

本项目初始 Cargo.lock 以固定 rc 提交的锁文件为基准，再由 Cargo 调整为本工作区的依赖图。
其中 noq 1.4.0 与 vendored noq-proto 1.4.0 配套。
直接删除锁文件或全量更新依赖可能选中接口不兼容的版本，依赖升级需要重新构建验证。

升级时先在 rc fork 完成同步与验证，再在 submodule 中检出选定提交，
核对根补丁配置、更新本仓库 Cargo.lock 并执行上述构建检查。
将 submodule 新提交指针、补丁配置和锁文件一并提交。
后续的库接口提取改动应先提交到 rc fork，再更新本仓库指针。

当前通过 path 依赖使用 rc 的公共库。为生命周期测试，submodule 中已增加
remote-control 的 library target 和 Node 最小公开接口，尚未完成 Node 与应用的全面解耦，
独立文件服务接口尚未提取，`cp` 复用终端协议中的文件传输。终端和桌面操作命令通过
`embedded` feature 适配 AIDesk 身份和本地 IPC，
未启用该 feature 时保留 rc 原有入口。fork 改动未提交时，父仓库的 submodule 指针无法保存这些源码改动。
