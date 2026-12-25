# AIDesk Relay

直接使用 `third_party/remote-control` 中的 rc-relay 实现。
`aidesk-relay` 仅将入口转调到 `rc_relay::cli::main()`，不另写中继协议或成员管理逻辑。
也可直接部署原 rc-relay 二进制；完整配置及部署方式见 [rc-relay 说明](../../third_party/remote-control/apps/rc-relay/README.md)。

```bash
cargo build -p aidesk-relay --locked
./target/debug/aidesk-relay --help
./target/debug/aidesk-relay --config /absolute/path/config.toml serve
./target/debug/aidesk-relay --config /absolute/path/config.toml codes
./target/debug/aidesk-relay --config /absolute/path/config.toml ui
```

参数、帮助中的程序名和版本、环境变量（如 `RC_RELAY_PUBLIC`）以及默认配置路径均沿用 rc-relay。
不带子命令时打开管理界面，启动服务需显式使用 `serve`。
Unix 上默认配置路径为 `/etc/rc-relay/config.toml`，默认状态目录为 `/var/lib/rc-relay`；
本机开发建议显式配置可写的独立状态目录，并使用未占用的监听端口。

最小配置示例（将地址替换为客户端可达的中继地址）：

```toml
state_dir = "/absolute/path/aidesk-relay-state"
public_urls = ["https://relay.example.com:7843"]
```

中转码、设备加入（`claim`）、成员和访客权限沿用 rc-relay 规则，
不会自动关联 AIDesk 账号或云端设备列表。Runtime 仍需配置该中继及设备连接授权。
现有 rc-relay 容器可以继续独立运行，无需替换它或修改账号服务部署。
