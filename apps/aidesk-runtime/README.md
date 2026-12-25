# AIDesk Runtime 命令示例

目前提供账号、设备管理、签名心跳 CLI，以及 `host`、`exec` 和 `shell` 命令。
以下命令从 AIDeskRuntime 仓库根目录执行。

## 编译与 adrt 别名

```bash
cd /Users/changtaowang/Home/Repos/AIDeskRuntime
cargo build -p aidesk-runtime --locked
```

生成的可执行文件为 `target/debug/aidesk-runtime`，可直接运行，无需每次使用 cargo run。

下面的别名将 `adrt` 指向该二进制，并固定使用当前阿里云服务和直连方式：

```bash
alias adrt="$PWD/target/debug/aidesk-runtime --server http://47.122.109.66:8080 --no-proxy"
adrt --help
```

`adrt` 是 shell 别名，二进制名称仍是 aidesk-runtime。别名只在当前终端生效。
如果希望新终端也能使用，可将下面这行加入 `~/.zshrc`，再执行 `source ~/.zshrc`：

```bash
alias adrt='/Users/changtaowang/Home/Repos/AIDeskRuntime/target/debug/aidesk-runtime --server http://47.122.109.66:8080 --no-proxy'
```

仓库位置变化时需相应修改路径。需要 release 版本时执行
`cargo build -p aidesk-runtime --release --locked`，并将别名中的 `target/debug` 改为 `target/release`。

## 本机身份与数据目录

Runtime 启动时由 DeviceService 自动准备本机身份：首次生成并持久化设备私钥，后续复用同一份。
不需要输入 `device.key`，注册和心跳也不再接受 `--key` 参数。
密钥初始化不需要网络或登录，可以先查看：

```bash
adrt identity
```

输出本机 `endpoint_id` 和 `key_path`，不会输出私钥内容。
默认文件位置为当前用户主目录下的 `~/.aidesk/device.key`（Windows 为 `%USERPROFILE%\.aidesk\device.key`）。
该位置已有密钥时直接复用，不自动用旧目录中的密钥覆盖。

需要自定义目录时使用 `--data-dir` 或 `AIDESK_DATA_DIR`，命令行参数优先：

```bash
adrt --data-dir /absolute/path/aidesk-data identity
```

同一数据目录始终代表同一设备身份，不随账号、服务地址、退出登录或解绑而变化。
更换目录会生成新的身份。新建目录和密钥在 Unix 上分别使用 0700、0600 权限；
并发启动也只会保存一份完整密钥。已有文件损坏或不可读时直接报错，不会自动替换。
若旧版本曾通过 `--key` 使用外部密钥，可将 `--data-dir` 指向原 `device.key` 所在目录以沿用身份（文件名需为 device.key）；
程序不会自动搜索、导入或修改其他 rc 实例的密钥。

自动初始化身份不会自动关联云端账号，仍需按下面的步骤登录和注册设备。

## 前台通信节点

```bash
adrt host
# 使用独立的数据目录
adrt --data-dir /absolute/path/aidesk-data host
```

`host` 不需要登录或账号服务器在线，复用 DeviceService 准备的 `device.key`。
启动成功后输出 `AIDesk host ready` 和本机 endpoint ID，与 `adrt identity` 一致。
进程在前台持续运行；按 Ctrl-C（Unix 也支持 SIGTERM）停止节点并释放身份锁。
同一身份已有节点运行时，再次启动会报错；停止后可使用原身份重新启动。

节点读取数据目录中的 rc `settings.txt` 配置。本阶段关闭 LAN 发现，
已有 rc 设备和 relay 配置仍按 rc 原有逻辑读取。节点不会自动注册设备或发送账号心跳，
尚未接入 `view`、桌面操作或操作系统后台服务。

## 远程执行和交互终端

控制端需要先启动 `adrt host`，并在另一个终端登录账号。被控端需要显式授权
控制端 `adrt identity` 输出的 endpoint ID：

```bash
# 被控端：替换为控制端的完整 endpoint_id，可重复 --allow 授权多个控制端
adrt host --allow <controller_endpoint_id>

# 控制端终端一：保持本地节点运行
adrt host

# 控制端终端二：替换为当前账号下目标设备的 10 位 device_code
adrt exec 0123456789 --shell sh 'printf "hello\\n"; exit 7'
adrt exec 0123456789 --json --timeout 10 'uname -a'
adrt exec 0123456789 --stdin < script.sh
adrt exec 0123456789 --file script.sh
adrt shell 0123456789
```

`exec` 和 `shell` 会查询当前账号的设备码，转换为 endpoint ID，然后通过本地 Node
建立连接；云端设备列表本身不授予控制权限。`--allow` 沿用 rc 的持久化自动接受授权，
后续省略参数不会撤销已有授权；本阶段尚未提供授权管理命令。

两端还需要可用的直连地址或 relay 路径；设备资料和账号心跳不保证远程连接可用。
离线内网使用时，沿用已有 rc 的设备地址或 relay 配置。

控制端所有命令必须使用同一个 `--data-dir`。本地 IPC 只监听回环地址，
连接信息和随机凭据保存在该目录的 `node-ipc.json`（Unix 权限 0600），
正常停止时删除；不要分享该文件。

`exec` 保留远端退出码，超时返回 124，本地或连接失败返回 255。
支持 `--cwd`、`--shell`、`--stdin`、`--file`、`--timeout`、`--detach`、
`--admin`、`--max-output` 和 `--json`，具体能力仍取决于被控端版本和平台。
`shell` 必须在真实终端中运行；它复用 rc 的交互、窗口大小同步和终端恢复逻辑。

## 账号注册与登录

首次使用先注册账号；已有账号直接登录：

```bash
adrt register-account --username jikewct
adrt login --username jikewct
adrt me
```

用户名为 3～32 个 ASCII 字母、数字、下划线、点或连字符，首尾空白会去除并转成小写。
注册密码要求 12～128 个字符，最多 512 字节。密码在终端隐藏输入，不会显示在屏幕上。
注册不会自动登录。注册、登录前会输出实际使用的 `Account server` 地址。

## 注册设备

```bash
adrt register-device --name "我的 Mac"
```

注册使用 DeviceService 管理的本机身份，私钥保持在本地，只提交公钥和挑战签名。
平台默认取当前操作系统，也可显式添加 `--platform macos`、`--platform windows` 或 `--platform linux`。

成功后返回设备资料，包括 `device_code`（10 位数字字符串）和 `endpoint_id`（公钥）。
同一账号、同一密钥重复注册会保留设备 ID 和数字码，并更新注册元数据。

## 查询、重命名和解绑

下面的 `0123456789` 只是示例，需替换为注册返回的实际 device_code，保留前导零。

```bash
# 当前账号所有设备
adrt devices

# 设备详情
adrt show-device 0123456789

# 重命名
adrt rename-device 0123456789 --name "开发工作站"

# 解除当前账号与设备的绑定
adrt unbind-device 0123456789
```

解绑不会删除本机密钥或服务端设备身份记录。重新绑定需要使用该设备私钥再次注册。

## 心跳与在线状态

注册设备后，使用返回的设备码发送心跳，DeviceService 自动使用本机密钥签名：

```bash
# 发送一次后退出
adrt heartbeat 0123456789 --once

# 持续运行，立即报到，随后每 30 秒发送一次
adrt heartbeat 0123456789
```

持续模式可通过 Ctrl-C 或 SIGTERM 结束。服务端最近 90 秒收到有效心跳且会话有效时，设备显示在线。
设备列表返回 `online` 和 `last_seen_at`；后台设备目录也会展示并定期刷新。
在线表示心跳进程最近报到，不保证 rc Node 已启动或远程连接可用。

## 退出与会话

```bash
adrt logout
```

会话保存在系统凭据存储中，macOS 使用 Keychain，按服务地址隔离，不保存账号密码。
同一系统用户的多个终端共享该存储。已有有效会话时，再次 login 会提示
`A session is already active; log out before switching accounts`，此时可先执行 `adrt me`。
切换账号需要先 logout。服务端支持多个独立登录会话，退出当前会话不会撤销其他独立会话。

## 服务地址与代理排查

上面的 adrt 别名已固定阿里云地址和 `--no-proxy`。不使用别名时，也可以显式指定：

```bash
./target/debug/aidesk-runtime \
  --server http://47.122.109.66:8080 \
  --no-proxy \
  login --username jikewct
```

或者使用环境变量配置地址：

```bash
export AIDESK_SERVER_URL='http://47.122.109.66:8080'
./target/debug/aidesk-runtime --no-proxy login --username jikewct
```

`--server` 优先于环境变量；两者均未设置时，默认访问 `http://127.0.0.1:8080`。
`--server` 应放在子命令前。环境变量只对当前终端及其子进程生效，新窗口需要重新设置。
不传 `--no-proxy` 时会使用 HTTP_PROXY、HTTPS_PROXY、ALL_PROXY 等环境代理设置。
切换 adrt 的目标服务时，需要修改别名中固定的地址。

| 提示 | 检查方式 |
| --- | --- |
| 注册输入错误 / HTTP 400 | 检查用户名格式及密码长度；新版本会在请求前提示不符合的注册要求 |
| 登录 HTTP 401 | 检查账号是否已注册、密码是否正确、账号是否启用 |
| 已有有效会话 | 使用 `adrt me`；需切换账号时先 logout |
| HTTP 502 (`http_error`) | 检查实际 Account server 地址和代理；错误请求本机地址经代理可产生 502，可显式指定云端地址并使用 --no-proxy |
| 密钥读取失败 | 检查默认目录或 --data-dir / AIDESK_DATA_DIR 指定目录及已有文件，不要通过删除密钥来重试 |

服务端及网页后台维护见 [部署说明](../../deploy/README.md)，客户端库接口见
[aidesk-device 说明](../../crates/aidesk-device/README.md)。
