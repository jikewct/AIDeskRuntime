# AIDesk 架构

# AIDesk Runtime 命令示例

目前提供账号、设备管理、签名心跳 CLI，以及 `host`、`exec`、`shell`、`cp`、`desktop`、`view` 和 `lobby` 命令。
以下命令从 AIDeskRuntime 仓库根目录执行。

供 AIDesk 使用的账号和设备本地接口见 [Runtime IPC 协议](IPC.md)。
`host` 提供版本化 JSON API，兼容已有远控 IPC。

账号和设备 CLI、远控命令的设备码查询均通过本地 Host API 执行。
请先在一个终端运行 `adrt host`，再在另一个终端登录、管理设备或执行远控。
这些业务命令使用同一数据目录下 Host 的账号服务器、代理设置和凭据。
默认将登录令牌明文保存在数据目录内，详见[会话存储](#session-storage)。
`--server`、`--no-proxy` 只配置新启动的 Host，不覆盖已经运行的 Host。
大厅只连接已运行的 Host。当前需要手动启动 Host，没有自动启动或系统服务。
Host 未运行时明确报错，不自动启动临时账号服务或生成身份。
`identity` 仍可独立离线初始化身份。Viewer 窗口仍由用户桌面侧创建：Windows 使用大厅进程内 Viewer，
其它平台保留用户侧子进程；本次不将窗口启动迁入 Host。

桌面宿主通过 `aidesk-rc::desktop_bridge::DesktopHost` 接入 Viewer／分屏窗口启动、终端按钮和大厅会话状态回调。
rc 不再硬编码 Runtime 的内部启动命令，具体职责和验收范围见[桌面会话桥接](../../docs/session-bridge.md)。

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
默认文件位置为当前用户主目录下的 `~/.aidesk/aidesk/device.key`（Windows 为 `%USERPROFILE%\.aidesk\aidesk\device.key`）。
该位置已有密钥时直接复用，不自动用旧目录中的密钥覆盖。

CLI 和脚本按显式目录、`AIDESK_DATA_DIR`、默认目录的顺序选择。支持以 `~/` 开头的目录。修改 `~/.zshrc` 后需重新加载配置或打开新终端。旧身份仍在 `~/.aidesk` 时，可显式指定旧目录继续使用。

```bash
adrt --data-dir /absolute/path/aidesk-data identity
```

同一数据目录始终代表同一设备身份，不随账号、服务地址、退出登录或解绑而变化。
更换目录会生成新的身份。新建目录和密钥在 Unix 上分别使用 0700、0600 权限；
并发启动也只会保存一份完整密钥。已有文件损坏或不可读时直接报错，不会自动替换。
若旧版本曾通过 `--key` 使用外部密钥，可将 `--data-dir` 指向原 `device.key` 所在目录以沿用身份（文件名需为 device.key）；
程序不会自动搜索、导入或修改其他 rc 实例的密钥。

单独初始化身份不会访问服务器。启动 host 后，无需账号登录，宿主会凭本机密钥自动注册设备、获取稳定的 10 位设备码并发送设备心跳；主动登录时自动尝试绑定本机。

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
已有 rc 设备和 relay 配置仍按 rc 原有逻辑读取。Runtime 无需登录即自动注册本机身份并发送设备心跳，
尚未接入操作系统后台服务。默认构建的 host 为 headless；
被控端需要执行桌面操作时，使用下面的 `desktop` 构建。

## 按数据目录启动和停止 Host 与大厅

先在仓库根目录执行 `cargo build -p aidesk-runtime --features desktop --locked`。脚本使用 `target/debug` 下的桌面版本。启动时先用 `host-status` 验证本地 IPC，已有 Host 则直接复用，否则先启动 Host，等它就绪后再启动大厅。账号服务离线不影响此检查。

两个脚本都使用 `runtime [目录] [start|stop]`，目录在前，操作在后。省略目录时优先读取 `AIDESK_DATA_DIR`，未设置时使用 `~/.aidesk/aidesk`，省略操作时执行 `start`。单独传入 `stop` 会停止默认目录的 Host 与大厅。

macOS 和 Linux 使用 [Bash 脚本](../../scripts/runtime.sh)。

```bash
./scripts/runtime.sh
./scripts/runtime.sh stop
./scripts/runtime.sh "$HOME/.aidesk-test" start
./scripts/runtime.sh "$HOME/.aidesk-test" stop
```

Windows 使用 [PowerShell 脚本](../../scripts/runtime.ps1)。

```powershell
.\scripts\runtime.ps1
.\scripts\runtime.ps1 stop
.\scripts\runtime.ps1 "$HOME\.aidesk-test" start
.\scripts\runtime.ps1 "$HOME\.aidesk-test" stop
```

脚本沿用仓库 `adrt` 的直连配置，默认账号服务为 `http://47.122.109.66:8080`（明文 HTTP）。启动新 Host 前可用环境变量 `AIDESK_SERVER_URL` 指定其他地址。已运行的 Host 保持原配置。

停止脚本会先请求退出由新版脚本启动的同目录大厅，再通过已认证的本机 IPC 停止该目录的 Host，包括启动时复用的 Host。停止会断开相关会话，保留密钥和配置。若大厅由旧脚本或其他命令启动，请从托盘退出。仅关闭大厅不会停止 Host。

也可以单独管理 Host，无需运行大厅或登录账号。

```bash
adrt --data-dir "$HOME/.aidesk-test" host-status
# 查询本机节点、账号、设备码与心跳的内存快照
adrt --data-dir "$HOME/.aidesk-test" status
adrt --data-dir "$HOME/.aidesk-test" host-stop
```

`host-stop` 等待 IPC 清理和节点锁释放，已停止时可重复执行。旧版 Host 不支持此命令，请在原终端按 Ctrl+C 停止并更新。脚本不安装系统服务，也不配置开机自启。

## 原生大厅

```bash
cargo build -p aidesk-runtime --features desktop --locked
# 终端一，保持运行
adrt host
# 终端二，使用同一数据目录
adrt lobby
```

大厅使用 DeviceService 的持久化身份、rc 本地连接状态、连接码和中继配置。
账号设备目录通过 Runtime IPC 的 `device.directory` 统一入口，调用宿主的
`DeviceService.list_devices()`，在同一请求内返回账号资料和设备列表。
大厅使用 host 配置的账号服务器，复用该 Host 的登录会话。每 15 秒自动刷新，也可在设备页手动刷新。
未登录、会话失效或网络异常时会显示提示，本地节点及本地 rc 设备列表仍可使用。
交互终端可直接运行 `adrt login` 并按提示输入用户名和密码，也可用 `adrt login --username alice`。登录或退出后，下次刷新会重新读取共享会话。

云端设备按 `endpoint_id` 与本地设备合并去重：本机在左侧显示账号名称和设备码，账号栏明确显示“本机设备号”，
其他账号设备即使离线也会显示设备卡片，卡片保留 10 位设备码和账号在线状态。
设备心跳与远控连接状态分别显示；设备在线不代表已经取得连接路由或控制授权。
开发期同账号设备自动互信。两端启动普通 `adrt host`，登录并绑定到同一账号即可。目标 Host 按连接认证的 endpoint_id 校验双方是否都在账号设备目录中。通过校验后，桌面、终端、命令、文件、远程管理、全部项目和 AI 会话（含正文、执行、取消）均免确认。系统权限、锁屏策略和会话占用检查继续生效。
账号互信只保存在内存中。登录、绑定和解绑后触发刷新，平时每 30 秒刷新，也可在目标机执行 `adrt devices` 立即刷新。目标端退出登录、切换账号或后台刷新失败时清除自动授权，已有显式授权保持不变。控制端退出登录不等于解绑，移除丢失或不再信任的设备应从账号解绑。
账号设备卡片提供复制设备码，尚未接入云端重命名、分组和解绑；本机设置页修改的仍是本地 rc 名称。
遇到退出登录、会话撤销或刷新失败时会清除云端显示缓存，避免继续显示旧账号设备。

大厅未登录时也会在提示栏显示本机设备号；服务器暂不可达时显示获取状态并自动重试。
当前大厅不提供账号登录表单；如需绑定和管理账号设备，可在宿主启动后通过 CLI 登录。
设备心跳由拥有节点的 Runtime 自动管理，附着已有 host 的大厅不会重复启动心跳。

如果指定 `--data-dir`，两个终端使用相同的目录。大厅校验本机身份、IPC 凭据和协议版本，
不会创建或停止节点。Host 未运行时，大厅会提示先运行 `adrt host`。Host 重启后请重新打开大厅。
重复运行 `adrt lobby` 会唤醒已有窗口。关闭窗口隐藏到托盘，退出大厅后 Host 继续运行。
不同目录的大厅互相独立，不共用设备身份。

大厅的远程桌面复用 rc 查看器，并通过 ADRT 内部入口继承本机身份和 IPC；
终端使用 `__rc-shell`。数据目录可以包含空格，启动子进程不依赖 `adrt` shell 别名。
两端仍需有效路由。Host 根据账号设备目录授权，无需打开大厅。

首期保留设备、连接码、会话、本机名称、主题、语言、快捷键、文件传输和中继配置。
LAN 发现保持关闭；插件、驱动、系统服务、自启动、rc 更新及 rc 专用网络修复入口暂不接入。
平台权限和远程桌面要求与下文的 `view` 相同，接收桌面操作的节点需启用 `desktop`。

<a id="rust-remote"></a>
## 项目和 AI 会话

启动 Host 后即可在大厅展开“项目与 AI 会话”，或用以下命令管理项目。目录须已存在，不要求 Git。项目和会话 ID 均取自上一条命令返回的 JSON。

```powershell
adrt project open "E:\work\demo"
adrt project list
adrt project rename <项目ID> "演示"
adrt project session create <项目ID> --title "检查启动流程"
adrt project session list <项目ID>
adrt project session get <项目ID> <会话ID>
adrt project session rename <项目ID> <会话ID> "启动流程"
adrt project session remove <项目ID> <会话ID>
adrt project remove <项目ID>
```

移除项目只隐藏索引。重新打开目录会恢复项目及未移除的会话。创建会话不会调用模型，首次发送消息时选择提供方。

Host 在 `<data-dir>/projects.db` 中用 SQLite 保存项目和会话元数据。新会话的正文文件位于 `<项目目录>/.ai/sessions/<session_id>.jsonl`，初始为空。移除会话会隐藏索引，保留正文。远程项目的数据库和正文都在目标设备上。备份时需要同时保留数据库和各项目的 `.ai` 目录，分享项目时请留意其中的对话内容。

升级后首次调用项目接口会自动导入旧版 `projects.json`。导入成功后保留旧文件作为备份，后续只读写 SQLite 索引。旧版没有保存聊天正文，迁移时不会向旧项目目录批量写入空文件。

同账号无需授权参数。需要显式授权时，控制端运行 `adrt identity` 查看自己的 `endpoint_id`。在目标机启动 Host 时用 `adrt host --allow-projects <控制端endpoint_id>` 授权该设备管理全部项目及会话摘要。可重复指定，该授权随 Host 退出失效。已有 `--allow` 不包含项目授权。控制端登录后可通过设备目录中的目标设备码调用。

```bash
adrt project --device 0123456789 open /srv/demo
adrt project --device 0123456789 list
adrt project --device 0123456789 session list <项目ID>
```

Rust 使用 `client.projects(None)` 或 `client.projects(Some("0123456789"))`。恢复已保存的远程选择时可追加 `.expect_endpoint(&endpoint_id)` 校验目标。详见 [ProjectService](../../docs/project-service.md) 和 [IPC](IPC.md)。

## AI 对话

在项目所在设备安装 Codex 或 Claude Code，并以运行 Host 的用户完成该 CLI 的登录。启动 Host 后可从大厅的“项目与 AI 会话”打开会话，选择提供方，发送消息或停止生成。发出请求可能产生提供方费用。

```powershell
adrt ai providers
adrt ai models --provider codex
adrt ai models --provider claude_code --refresh
$p = adrt project open "E:\work\demo" | ConvertFrom-Json
$s = adrt project session create $p.id --title "项目结构" | ConvertFrom-Json
# 从模型列表中选择支持 high 的模型。也可跳过配置，沿用提供方默认值。
$list = adrt ai models --provider codex | ConvertFrom-Json
$m = $list.models | Where-Object { $_.reasoning_efforts -contains 'high' } | Select-Object -First 1
if ($m) { adrt ai configure $p.id $s.id --model $m.id --reasoning-effort high }
$turn = adrt ai send $p.id $s.id --provider codex "从哪里启动？" | ConvertFrom-Json
# 单轮覆盖可在 send 后加 --reasoning-effort low（需模型支持）
# 清除默认值可用 adrt ai configure $p.id $s.id --clear-model --clear-reasoning-effort
adrt ai status $p.id $s.id
adrt ai events $p.id $s.id --after-seq 0 --wait-ms 1000
adrt ai cancel $p.id $s.id $turn.turn_id
```

Claude Code 首次发送使用 `--provider claude_code`。续聊省略 `--provider`。切换提供方请新建会话。发送支持 `--model` 和 `--turn-id <UUID>`，也可省略末尾文本并通过标准输入传入。要避免消息进入命令历史，优先使用标准输入。

`send` 返回受理结果。用 `events` 返回的 `next_seq` 作为下一次 `--after-seq`，连续读取至本轮出现 `turn.completed`、`turn.failed`、`turn.cancelled` 或 `turn.interrupted`。连接失败时先查询状态，重试相同请求须复用原轮次 ID。每台 Host 同时最多执行四轮，每个会话最多一轮。关闭窗口不会中止任务。

Host 从绝对 PATH 目录查找本机 CLI，也可在启动前设置 `AIDESK_CODEX_BIN` 或 `AIDESK_CLAUDE_BIN` 指向可信可执行文件的绝对路径。Windows 使用原生 exe，支持常见 npm 原生二进制目录。版本探测不触发登录，`auth_state=unknown` 表示未核验登录。只在可信项目内使用，提供方本身可能在用户目录保留上下文。

### 远程访问

同账号已自动获得 AI 权限。显式授权时，目标机使用 `adrt host --allow-projects <控制端endpoint_id> --allow-ai <同一endpoint_id>` 同时授权。授权覆盖该 Host 的全部项目、对话正文、发送和取消权限，随 Host 退出失效。控制端可执行 `adrt ai --device 0123456789 status <项目ID> <会话ID>`。恢复已保存的设备可加 `--expected-endpoint-id`。

远程发送默认关闭。使用隔离模式时，目标机管理员需为对应提供方配置 `AIDESK_REMOTE_CODEX_BIN` 或 `AIDESK_REMOTE_CLAUDE_BIN`，指向已隔离的可信启动程序。它需要接受与官方 CLI 一致的参数及标准输入输出协议，在传入的工作目录内只读执行，限制工作区外访问、命令、hooks 和外部工具，并为连续调用保留同一用户的原生上下文。Runtime 不提供或验证外部沙箱，不能用未隔离的普通 CLI 代替。未配置且未启用下述同账号模式时仍可授权查看历史，远程发送返回 `forbidden`。

仅在信任账号下全部设备时，可在目标 Host 启动前设置 `AIDESK_ALLOW_ACCOUNT_CODEX=1` 并重启。此时已验证的同账号设备可使用目标机用户的普通 Codex 和登录状态，仍采用只读沙箱，但缺少外部启动器的隔离。仅通过 `--allow-ai` 授权的设备和 Claude Code 不适用。若设置了 `AIDESK_REMOTE_CODEX_BIN`，则始终优先使用该启动器，路径无效也不会回退。取消同账号模式需移除开关并重启 Host。

详见 [AIService](../../docs/ai-service.md) 和 [IPC 协议](IPC.md)。

## Rust 远控接口

从 `RuntimeClient::connect` 连接本机 Host，再用 `client.remote()` 按设备码操作目标。下表中的方法都需要 `.await`，返回值省略了外层 `anyhow::Result`。

| 任务 | 调用 | 成功返回 |
| --- | --- | --- |
| [查询目标](#remote-start) | `remote.resolve(code)` | `RemoteTarget`，含设备码、名称和 endpoint ID |
| [执行命令](#remote-start) | `remote.exec(code, command, options)` | `ExecResult`，含退出码、输出和超时标记 |
| [交互终端](#remote-shell) | `remote.shell(code)` | `i32` 退出码 |
| [上传](#remote-copy) | `remote.upload(code, local, remote_path, options)` | `CopyResult` |
| [下载](#remote-copy) | `remote.download(code, remote_path, local, options)` | `CopyResult` |
| [枚举窗口](#remote-desktop) | `remote.windows(code, filter, wait_secs)` | `WindowList` |
| [截图](#remote-desktop) | `remote.screenshot(code, options)` | `Screenshot`，含编码后的图片字节 |
| [查询或操作控件](#remote-desktop) | `remote.ui_action(code, action)` | `UiResult::Tree(nodes)` 或 `UiResult::Done` |
| [打开查看器](#remote-viewer) | `remote.open_view(code, options)` | `SessionHandle`，限 `desktop` 构建 |

<a id="remote-start"></a>
### 连接并执行第一条命令

1. 在被控端运行 `adrt host` 并登录同一账号。需要截图、控件操作或远程桌面时，被控端要运行桌面版 Host。
2. 在控制端运行 `adrt host` 并保持运行。在另一个终端用 `adrt login --username <用户名>` 登录，运行 `adrt devices` 找到已绑定的目标设备。两端使用同一账号服务。设备码用十位字符串表示，保留前导零。
3. 在调用项目的 `Cargo.toml` 中加入依赖。以下路径假设调用项目和 `aidesk-runtime` 同在 `apps/` 下。只在使用 Viewer 时需要给调用方启用 `desktop`。

```toml
[dependencies]
aidesk-runtime = { path = "../aidesk-runtime", features = ["desktop"] }
anyhow = "1"
tokio = { version = "1", features = ["macros", "rt-multi-thread", "time"] }
```

将以下内容放入 `src/main.rs`，替换设备码后运行 `cargo run`。如果 Host 用 `--data-dir` 指定了目录，将 `None` 换成 `Some(std::path::Path::new("实际目录"))`。

```rust
use aidesk_runtime::{ExecOptions, RuntimeClient};
use anyhow::{Result, ensure};

#[tokio::main]
async fn main() -> Result<()> {
    let client = RuntimeClient::connect(None).await?;
    let status = client.status().await?;
    ensure!(status.node_running, "本机节点未运行");
    ensure!(status.user.is_some(), "请在控制端登录");

    let code = "0123456789";
    let remote = client.remote();
    let result = remote.exec(code, "hostname", ExecOptions {
        timeout_secs: 10,
        ..Default::default()
    }).await?;
    print!("{}", result.stdout);
    eprint!("{}", result.stderr);
    ensure!(!result.timed_out, "远端命令超时");
    ensure!(result.exit_code == 0, "远端退出码 {}", result.exit_code);
    Ok(())
}
```

只查询目标时用 `let target = remote.resolve(code).await?;`。其他方法会自行解析一次设备码并由对端授权，无需预先调用 `resolve`。命令非零退出和超时仍会返回 `ExecResult`。可用 `result.truncated` 判断输出是否被截断，默认 stdout 和 stderr 各保留最多 1 MiB。

下面各段是独立的辅助函数。将所需函数放在 `main` 外，按示例说明在 `main` 的 `Ok(())` 前调用。

<a id="remote-shell"></a>
### 第 4 步 · 交互终端

在当前终端调用 `interactive(&client, code).await?;`。标准输入和输出都必须连接终端，同一进程同时只能打开一个交互 shell。

```rust
async fn interactive(client: &RuntimeClient, code: &str) -> Result<()> {
    let exit_code = client.remote().shell(code).await?;
    println!("远端 shell 退出码 {exit_code}");
    Ok(())
}
```

输入 `exit` 后返回退出码。断线时返回错误，两种情况都会恢复终端模式。应等待调用结束，丢弃 future 不会终止后台的阻塞调用。

<a id="remote-copy"></a>
### 第 5 步 · 上传与下载

在当前目录准备 `report.txt`。目标是 Windows 时调用 `copy_report(&client, code, r"C:\Temp\report.txt").await?;`，Linux 或 macOS 可用 `copy_report(&client, code, "/tmp/report.txt").await?;`。请选用可写的目标目录，已有同名文件会被覆盖。

```rust
async fn copy_report(client: &RuntimeClient, code: &str, remote_path: &str) -> Result<()> {
    use aidesk_runtime::CopyOptions;

    let remote = client.remote();
    let dir = std::env::current_dir()?;
    let options = CopyOptions {
        excludes: vec!["*.tmp".into()],
        max_bytes: 20 * 1024 * 1024,
        admin: false,
    };
    let up = remote.upload(code, dir.join("report.txt"), remote_path, options.clone()).await?;
    println!("上传 {} 个文件，{} 字节，耗时 {} ms", up.files, up.bytes, up.duration_ms);

    let down = remote.download(code, remote_path, dir.join("returned.txt"), options).await?;
    println!("下载 {} 个文件，{} 字节，耗时 {} ms", down.files, down.bytes, down.duration_ms);
    Ok(())
}
```

两个方向都是源路径在前、目标路径在后。两端均需绝对路径，Rust 的远端路径不加 CLI 的 `设备码:` 前缀。目录递归复制，`max_bytes` 限制本次传输总字节数，0 表示不限。超限、源文件缺失或权限不足会返回错误，已写入的文件可能保留。

<a id="remote-desktop"></a>
### 第 6 步 · 枚举窗口、截图和操作控件

调用 `inspect_window(&client, code, "记事本").await?;`，把筛选词替换成目标窗口标题或应用名的一部分。示例只在匹配到一个窗口时继续，避免选错窗口。`windows(code, None, 0.0)` 会立即列出所有可见窗口和显示器。

```rust
async fn inspect_window(client: &RuntimeClient, code: &str, filter: &str) -> Result<()> {
    use aidesk_runtime::{ScreenshotOptions, UiAction, UiResult};

    let remote = client.remote();
    let list = remote.windows(code, Some(filter), 2.0).await?;
    for window in &list.windows {
        println!("{} {}", window.hwnd, window.title);
    }
    ensure!(list.windows.len() == 1, "请调整筛选词，确保只匹配一个窗口");
    let hwnd = Some(list.windows[0].hwnd);
    let shot = remote.screenshot(code, ScreenshotOptions {
        hwnd,
        format: Some("png".into()),
        ..Default::default()
    }).await?;
    let path = format!("window.{}", shot.format);
    std::fs::write(&path, &shot.bytes)?;
    println!("已保存 {path}，{} × {}", shot.width, shot.height);

    if let UiResult::Tree(nodes) = remote.ui_action(code, UiAction::tree(hwnd)).await? {
        for node in nodes {
            println!("{} {} {}", node.control_type, node.name, node.auto_id);
        }
    }
    Ok(())
}
```

截图也可指定 `monitor: Some(0)` 或 `region: Some([x, y, width, height])`，默认最大宽度为 1280，格式为 JPG，质量为 82。`UiAction::tree` 默认最多遍历 6 层、120 个节点。

确认上一步返回的窗口句柄和控件 `auto_id` 后，可调用 `invoke_control(&client, code, hwnd, "实际控件 ID").await?;`。这里的 `hwnd` 是 `u64`。窗口重开后应重新枚举。

```rust
async fn invoke_control(client: &RuntimeClient, code: &str, hwnd: u64, id: &str) -> Result<()> {
    use aidesk_runtime::{UiAction, UiResult};

    ensure!(!id.is_empty(), "请选择有 auto_id 的控件");
    let action = UiAction::Invoke {
        hwnd,
        auto_id: id.into(),
        name: String::new(),
        control_type: String::new(),
    };
    let result = client.remote().ui_action(code, action).await?;
    ensure!(matches!(result, UiResult::Done), "未收到操作完成响应");
    Ok(())
}
```

其他动作包括 `SetValue`、`Click`、`Type`、`Key`、`Scroll` 和 `Focus`，具体字段见 [UiAction](src/remote_service/gui.rs)。如果连接在操作后中断，对端可能已经执行，先查询界面状态再决定是否重试。

<a id="remote-viewer"></a>
### 第 7 步 · 打开、观察和关闭 Viewer

先在仓库根目录运行 `cargo build -p aidesk-runtime --features desktop --locked`。调用 `preview(&client, code).await?;` 会打开只读窗口，15 秒后请求关闭。默认从调用程序所在目录查找 `aidesk-runtime`（Windows 为 `aidesk-runtime.exe`）。如果两者位于不同目录，在 `ViewOptions` 中设置 `executable: Some(桌面版可执行文件的绝对路径.into())`。

```rust
async fn preview(client: &RuntimeClient, code: &str) -> Result<()> {
    use aidesk_runtime::{SessionPhase, ViewOptions};
    use tokio::time::{Duration, sleep};

    let mut handle = client.remote().open_view(code, ViewOptions {
        view_only: true,
        ..Default::default()
    }).await?;
    let timer = sleep(Duration::from_secs(15));
    tokio::pin!(timer);
    let mut closing = false;
    loop {
        tokio::select! {
            _ = &mut timer, if !closing => {
                handle.close();
                closing = true;
            }
            event = handle.next_event() => {
                let event = event.ok_or_else(|| anyhow::anyhow!("未收到 Viewer 终态"))?;
                println!("会话 {} 目标 {} {:?}", event.local_id, event.target, event.phase);
                match event.phase {
                    SessionPhase::Closed | SessionPhase::Cancelled => return Ok(()),
                    SessionPhase::Failed => anyhow::bail!("Viewer 启动或连接失败"),
                    _ => {}
                }
            }
        }
    }
}
```

`open_view` 返回句柄表示本地已受理，收到 `Connected` 才表示已连接。`Waiting` 表示等待授权，`Paused` 表示暂停。`close()` 可以重复调用，收到终态后才完成回收。每个调用进程对同一目标只允许一个受管窗口。只需监听时，可用 `handle.on_session_event(|event| println!("{:?}", event.phase)).await;` 代替事件循环。

更多参数和验收项见 [Runtime 设计文档](doc/runtime-design.md#remote)。

## 远程执行和交互终端

两端启动 Host 并登录同一账号后即可执行命令。

```bash
# 被控端（同账号）
adrt host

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
建立连接。目标 Host 验证同账号成员后自动接受。`--allow` 沿用 rc 的持久化自动接受授权，
后续省略参数不会撤销已有授权；本阶段尚未提供授权管理命令。

两端还需要可用的直连地址或 relay 路径；设备资料和设备心跳不保证远程连接可用。
离线内网使用时，沿用已有 rc 的设备地址或 relay 配置。

控制端所有命令必须使用同一个 `--data-dir`。本地 IPC 只监听回环地址，
连接信息和随机凭据保存在该目录的 `node-ipc.json`（Unix 权限 0600），
正常停止时删除；不要分享该文件。

`exec` 保留远端退出码，超时返回 124，本地或连接失败返回 255。
支持 `--cwd`、`--shell`、`--stdin`、`--file`、`--timeout`、`--detach`、
`--admin`、`--max-output` 和 `--json`，具体能力仍取决于被控端版本和平台。
`shell` 必须在真实终端中运行；它复用 rc 的交互、窗口大小同步和终端恢复逻辑。

### 同一台 Mac 上测试两个节点

如果目标设备码对应当前控制端 host 的身份，`exec` 会报
`Connecting to ourself is not supported`。rc Node 不支持连接自身；
同机测试需要使用不同数据目录，分别生成控制端和被控端身份。

终端一启动控制端，记下 `identity` 返回的 `endpoint_id`。

```bash
adrt --data-dir ~/.aidesk-a identity
adrt --data-dir ~/.aidesk-a host
```

终端二用独立目录启动被控端，替换下面的控制端 ID。

```bash
adrt --data-dir ~/.aidesk-b host --allow <controller_endpoint_id>
```

终端三让两个 Host 分别登录同一测试账号。使用 B 的设备码从 A 发起连接。已有有效会话时可跳过对应的登录命令。

```bash
adrt --data-dir ~/.aidesk-a login --username alice
adrt --data-dir ~/.aidesk-b login --username alice
adrt --data-dir ~/.aidesk-b device-code
adrt --data-dir ~/.aidesk-a exec <B_device_code> --shell sh 'ls'
adrt --data-dir ~/.aidesk-a shell <B_device_code>
```

`--shell` 指定解释器，`ls` 是要执行的命令。三个终端使用同一个账号服务地址。默认文件模式下，两个数据目录分别保存独立令牌，退出一端不会退出另一端。
两端仍需有可用的直连或 relay 路径。测试被控端使用独立持久化身份，
不要把它的密钥复制到控制端目录，否则两者又会变成同一身份。

## 文件复制

```bash
# 上传文件或文件夹；远端使用 device_code:path
adrt cp './资料 with spaces' '0123456789:Documents'
adrt cp --exclude '*.tmp' --max-size 100 ./project '0123456789:Desktop'

# 下载，也可以指定新的本地文件名
adrt cp '0123456789:Documents/report.pdf' ./report-copy.pdf

# Windows 远端路径保留盘符
adrt cp ./report.pdf '0123456789:D:\Documents\report.pdf'
```

一次复制必须恰有一端是远端。设备码、登录、本地 host 和被控端授权要求与 `exec` 相同。
已有目标目录会接收源文件名或源目录名；不存在的目标路径用作新的名称。
现有同名文件会覆盖，不执行删除其他文件的镜像同步。`--max-size` 单位为 MiB，
0 表示无限制，`--exclude` 可重复；上传和下载均沿用 rc 的过滤与大小检查。
路径沿用 rc 的 `device:path` 解析规则，单字符 Windows 盘符不视为远端；
其他包含冒号的本地路径暂不支持。

## 桌面操作

命令发送端可使用默认构建；**接收桌面操作的 host** 需要启用 `desktop`：

```bash
cargo build -p aidesk-runtime --features desktop --locked
# 重新启动被控端 host
adrt host --allow <controller_endpoint_id>
```

macOS host 会请求屏幕录制和辅助功能权限，并在主线程运行 AppKit 事件循环。
需要在「系统设置 → 隐私与安全性」中允许相应权限；修改权限后按系统提示重启 host。
缺少权限、没有活动桌面或目标平台不支持时，命令会报告错误。

```bash
adrt desktop windows 0123456789 --json
adrt desktop shot 0123456789 --out ./screen.png --format png --max-width 1280 --json
adrt desktop shot 0123456789 --out ./window.jpg --hwnd 12345
adrt desktop ui 0123456789 tree --hwnd 12345 --json
adrt desktop ui 0123456789 focus 12345
adrt desktop ui 0123456789 click 100 80 --hwnd 12345
adrt desktop ui 0123456789 type 'Hello' --hwnd 12345
adrt desktop ui 0123456789 key 'cmd+a' --hwnd 12345
adrt desktop ui 0123456789 scroll 500 400 -120
```

`windows` 返回的 `hwnd` 是 rc 的跨平台窗口标识。`click --hwnd` 的坐标相对于该窗口，
不带窗口标识时使用桌面坐标。`ui` 还提供 `invoke` 和 `set-value`；
UI 树和操作能力按 rc 对应平台实现执行。截图保存到控制端，不会修改被控端文件。
本阶段不启用虚拟显示管理，虚拟显示和后台点击等参数受上游平台能力限制。

## 远程桌面查看器

控制端和被控端均需使用 `desktop` 构建。控制端保持本地 host 运行、登录账号，
被控端对同账号设备自动授权，要求与 `exec` 相同：

```bash
cargo build -p aidesk-runtime --features desktop --locked
adrt view 0123456789
# 同一台 Mac 上用两个独立身份测试时必须禁用输入，避免输入回环
adrt view 0123456789 --view-only
# 已知直连地址可显式指定；自动关闭参数用于验证
adrt view 0123456789 --addr 192.168.0.110:21118 --view-only --seconds 10
```

目标地址必须是被控端实际监听的地址和端口，不是账号服务器的 HTTP 端口。
正常连接会先用设备码查询 endpoint ID，再从同一数据目录的本地 Node 获取路由。
`view` 还支持 `--no-public`、`--display`、`--fps` 和 `--mbps`，窗口在主线程运行。
关闭窗口会结束查看器进程和会话，本地常驻 host 保持运行。

画质和音频偏好分别位于控制端数据目录的 `quality.txt` 和 `audio.txt`。
查看器的分屏副窗和终端按钮使用内部命令继承设备身份，无需再次查询云端设备码。
内部命令不是公开 CLI，原有 rc 安装服务、helper、更新和虚拟显示管理不在此阶段接入。
macOS 的真实画面和输入仍要求被控端的屏幕录制及辅助功能权限；
仅能连接成功并不代表已经收到或显示画面。

## TODO：系统服务、helper 与更新（独立规划）

暂缓实施，后续单独推进：

- [ ] 系统服务：安装、卸载、启动、停止、状态查询及开机自启。
- [ ] 用户会话 helper：在登录用户会话中处理屏幕、输入和剪贴板，适配服务与桌面会话之间的通信。
- [ ] 生命周期管理：协调前台 host、系统服务和 helper，避免同一身份重复启动，处理登录、注销、重启和正常退出。
- [ ] 更新：下载并验证更新包，停止旧进程、替换程序并重新启动，提供失败恢复路径。
- [ ] 分平台接入：Windows 服务与用户会话、macOS LaunchAgent／必要 helper、Linux systemd 与图形会话。

实施前先明确优先平台、服务运行身份、数据目录和凭据存储访问方式，
以及账号退出、设备解绑后已有连接和持久化授权的处理规则。
复用 rc 实现时，需要适配 adrt 的程序路径、设备身份和内部命令入口，不能直接照搬安装命令。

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

## 获取设备码和绑定本机

运行 `adrt device-code` 获取本机的 10 位数字码。首次通过密钥挑战获取，之后直接返回进程内的设备码。
该操作无需登录。私钥只保存在本机，同一服务端和密钥对应稳定的设备码。

主动登录时尝试绑定本机。结果中的 `user` 为登录用户，`device_bound` 表示绑定是否成功。
绑定冲突或网络错误会保留登录状态，详情见 `binding_error`。解决问题后运行 `adrt bind-device` 重试。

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

解绑不会删除本机密钥或服务端设备身份记录。重新绑定可执行 `adrt bind-device` 或再次主动登录。

## 心跳与在线状态

`host`启动后立即用本机设备密钥获取设备码并发送心跳，
成功后每 30 秒续期，不要求账号登录或系统凭据存储可用。默认名称按平台使用 Mac、Windows PC 或 Linux PC。
登录状态和账号成员关系另行检查；退出登录、会话过期或解绑均不影响设备码和设备心跳。
Host 独立刷新账号成员关系。恢复会话、重启和心跳均不会重新绑定已解绑设备。
网络、限流和服务端异常按 5、10、20、40、60 秒退避重试，后台遇到服务繁忙时 5 秒后重试。
停止 host 会结束调度并等待已开始的上报完成；服务端在线状态在 90 秒窗口到期后自然失效。

可通过 [Runtime 状态快照](doc/runtime-design.md#events) 或 Runtime IPC 的 `device.heartbeat.status` 或 `runtime.info` 的 `heartbeat` 字段
查看调度状态、最近成功时间和错误摘要；大厅仍以服务端返回的账号在线状态为准。

运行 `adrt heartbeat` 可立即发送一次本机心跳。
服务端最近 90 秒收到有效设备心跳时，设备显示在线，与账号会话无关。
设备列表返回 `online` 和 `last_seen_at`；后台设备目录也会展示并定期刷新。
在线表示心跳进程最近报到，不保证 rc Node 已启动或远程连接可用。

## 退出与会话

```bash
adrt logout
```

<a id="session-storage"></a>
## 会话存储

```bash
adrt host                       # 默认文件模式
adrt host --session-store file  # 显式文件模式
adrt host --session-store keyring
```

只需在启动 Host 时选择一种模式。脚本新建 Host 默认使用文件，复用已运行的 Host 时沿用原配置。切换模式需要先停止 Host。两种存储互不迁移，也不在读写失败后自动切换。升级后首次使用文件模式需要重新登录，原系统凭据仍保留。

- **文件模式** 在 `<data-dir>/sessions/<SHA-256(server_origin)>.json` 原子写入用户资料、到期时间和明文访问令牌。哈希只用于文件名。请使用当前用户的私有目录，避免共享、同步或提交会话文件。macOS/Linux 目录权限为 0700，文件为 0600，Windows 使用仅限所有者的访问控制。文件模式不访问系统凭据服务。
- **Keyring 模式** 沿用系统凭据存储。同一系统用户、同一服务地址的不同数据目录共享登录状态。需要系统保护时可选择此模式。

注册只创建账号，登录成功后才保存会话，不保存密码。重启 Host 后自动验证会话。切换账号前先执行 `adrt logout`。正常退出会撤销当前令牌并删除对应会话，网络失败时保留凭据供重试。过期或收到 401 时清理会话。存储数据损坏会返回 `credential_store_error`，可显式退出后重新登录。损坏的会话无法用于服务端撤销，退出只能清理本地记录。

### 双客户端集成测试

使用独立的本机测试账号服务和临时 MySQL 数据库。测试启动两个真实 Host，创建测试账号和设备，重启控制端并执行远程命令。需要非回环 IPv4 地址。测试结束后可销毁测试库。

```bash
AIDESK_TEST_SERVER_URL=http://127.0.0.1:8080 cargo test --locked -p aidesk-runtime \
  --features desktop --test remote_flow two_hosts_isolate_file_sessions -- --ignored
```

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


| 提示                      | 检查方式                                                                 |
| ----------------------- | -------------------------------------------------------------------- |
| 注册输入错误 / HTTP 400       | 检查用户名格式及密码长度；新版本会在请求前提示不符合的注册要求                                      |
| 登录 HTTP 401             | 检查账号是否已注册、密码是否正确、账号是否启用                                              |
| 已有有效会话                  | 使用 `adrt me`；需切换账号时先 logout                                          |
| HTTP 502 (`http_error`) | 检查实际 Account server 地址和代理；错误请求本机地址经代理可产生 502，可显式指定云端地址并使用 --no-proxy |
| 密钥读取失败                  | 检查默认目录或 --data-dir / AIDESK\_DATA\_DIR 指定目录及已有文件，不要通过删除密钥来重试         |


服务端及网页后台维护见 [部署说明](../../deploy/README.md)，客户端库接口见
[aidesk-device 说明](../../crates/aidesk-device/README.md)。
