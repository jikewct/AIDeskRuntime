# Windows CLI

在仓库根目录的 PowerShell 中执行：

```powershell
cargo build -p aidesk-runtime --features desktop --locked
.\adrt.cmd --help
.\adrt.cmd identity
.\adrt.cmd register-account --username your_name
.\adrt.cmd login --username your_name
.\adrt.cmd me
.\adrt.cmd register-device --name "$env:COMPUTERNAME"
.\adrt.cmd devices
.\adrt.cmd heartbeat <注册返回的10位设备码> --once
```

注册和登录会交互式要求输入密码。密码要求 12～128 个字符；注册后需要单独登录。
`adrt.cmd` 使用 `target\debug\aidesk-runtime.exe`，固定连接
`http://47.122.109.66:8080` 并禁用 HTTP 代理。
当前地址为 HTTP，账号和会话通信未经过 HTTPS 加密。

设备身份默认保存在 `%USERPROFILE%\.aidesk\device.key`，账号会话保存在 Windows 凭据存储。
持续心跳使用 `.\adrt.cmd heartbeat <设备码>`，按 Ctrl+C 退出。
远程通信节点需另行执行 `.\adrt.cmd host`；设备注册和心跳不需要启动 host。

当前 rc 子模块的 Windows headless 构建存在条件编译问题，Windows 使用上述 desktop 构建命令。
