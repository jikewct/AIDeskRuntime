# Windows CLI

在仓库根目录的 PowerShell 中执行：

```powershell
cargo build -p aidesk-runtime --features desktop --locked
.\adrt.cmd --help
.\adrt.cmd identity
# 在另一个终端保持 .\adrt.cmd host 运行
.\adrt.cmd register-account --username your_name
.\adrt.cmd login --username your_name
.\adrt.cmd me
.\adrt.cmd device-code
.\adrt.cmd devices
.\adrt.cmd heartbeat
```

注册和登录会交互式要求输入密码。密码要求 12～128 个字符；注册后需要单独登录。
`adrt.cmd` 使用 `target\debug\aidesk-runtime.exe`，固定连接
`http://47.122.109.66:8080` 并禁用 HTTP 代理。
当前地址为 HTTP，账号和会话通信未经过 HTTPS 加密。

设备身份默认保存在 `%USERPROFILE%\.aidesk\aidesk\device.key`，账号会话默认保存在同一数据目录的 `sessions` 子目录，可用 `host --session-store keyring` 选择 Windows 凭据存储。
Host 自动获取设备码并每 30 秒发送心跳。`heartbeat` 手动上报一次，无需登录。

当前 rc 子模块的 Windows headless 构建存在条件编译问题，Windows 使用上述 desktop 构建命令。
