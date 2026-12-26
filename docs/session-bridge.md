# 桌面会话桥接

桥接位于 aidesk-rc::desktop_bridge，底层实现为 remote-control 的 embedded::desktop_bridge。
本地 Runtime 的桌面入口在打开 lobby、view、内部 Viewer 前注入 DesktopHost；host 命令不安装桌面启动器。

## 职责

| 接口 | 职责 |
| --- | --- |
| DesktopHost::viewer_command | 桌面宿主把 rc 的 Viewer 参数映射为本应用的可执行文件和内部子命令，返回尚未启动的 Command |
| DesktopHost::open_terminal | 桌面宿主在当前用户会话打开终端，使用既有身份和目标 endpoint |
| DesktopHost::session_event | 大厅会话状态通知：Connecting、Waiting、Connected、Paused、Closed、Failed、Cancelled |

宿主回调不访问账号 HTTP，不创建 Node，不提供授权；回调必须及时返回，不得重入图形事件循环。
状态通知在会话表锁外执行；终态由大厅会话拥有者在会话函数返回后发布。
它是本进程的桌面集成通知，不是已经实现的跨进程 Runtime 事件订阅 API。

## 连接与窗口

设备码仍经 RuntimeClient 请求本地 Runtime 解析。
会话证明、路由和授权仍由既有 rc 流程准备；不把证明或会话密钥放入启动参数或桥接状态事件。

- Windows 大厅主 Viewer 保留进程内方式，窗口注册和取消仍走原有窗口句柄。
- 其它平台大厅 Viewer 保留用户侧子进程方式，证明通过 stdin 传递，状态通过既有 stdout 协议读取。
- Viewer 分屏副窗也通过宿主 viewer_command 映射启动命令，保留原有管道、显示器参数及日志处理。
- 终端按钮由宿主实现平台启动方式，rc 不再硬编码 __rc-shell。
- rc 的大厅和分屏代码不再硬编码 __rc-view；内部命令名称仅由 aidesk-runtime 掌握。

返回 Command 后，rc 会话拥有者配置管道、启动并等待 Viewer，保留关闭/取消逻辑。
非 Windows 大厅的 Viewer 子进程增加作用域清理，证明写入或状态处理错误返回时也终止并回收子进程。
关闭 Viewer 不停止本地 Runtime；附着大厅仍不能停止已有 Host。
终端或其它远控操作结束后，最后一个活动使用会立即移除被控提示与快照中的 `hosting` 状态。
用于避免重复确认的空闲许可仍可缓存，但不计为活动控制；重新使用时恢复提示，多会话场景仅在最后一个使用结束后清除。

## 验证范围

Windows desktop 构建回归包含 CLI、身份、账号设备 API、Host ownership、终端授权及启动参数映射。
启动参数测试验证包含空格和 shell 字符的内容作为原始参数传递，且非 Viewer 命令被拒绝。
macOS/Linux 的实际窗口激活、子进程与分屏行为仍需对应系统实测；本机测试不代替双机画面、音频和输入验收。
默认 Windows headless 构建仍受既有 rc 条件编译问题阻塞。

完整远控任务 API、跨进程状态订阅以及系统服务与用户会话 helper 不属于本次桌面宿主桥接。
