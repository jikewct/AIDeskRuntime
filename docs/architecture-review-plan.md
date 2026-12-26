# 架构边界检查与完善方案

检查日期：2026-12-26。依据用户提供的“目标架构与实施进度”图及当前工作区源码。

## 本阶段实施状态

以下审计正文保留改造前的检查记录。现已完成第一批调整：

- RcService 接收自身的 NodeIdentity 配置，移除 aidesk-device 依赖；身份由 Runtime 转换转交。
- 新增 RuntimeClient；账号设备 CLI 与远控设备码解析均通过 Host API，使用 Host 的账号和配置。
- lobby 的设备目录复用 RuntimeClient；附着已有 Host 时不再创建第二个 DeviceService。
- Host 未运行时，业务 CLI 明确报错，不创建临时账号服务或设备身份。identity 仍可离线初始化。
- 保留大厅无 Host 时的便捷自建宿主模式；Windows 进程内 Viewer 和其它平台用户侧子进程模式保持不变。
- 桌面宿主会话桥接已接入，详见 [session-bridge.md](session-bridge.md)；完整远控任务 API、跨进程状态订阅及生命周期进一步拆分仍留待后续阶段。

验证：`cargo test -p aidesk-runtime -p aidesk-rc -p aidesk-device --features aidesk-runtime/desktop --locked --offline`
通过 36 项测试；格式与差异空白检查通过。Cargo metadata 确认两个服务互不依赖。
未执行本次改造后的真实双机图形会话验收。
默认 Windows headless 检查仍被第三方 rc 既有条件编译错误阻塞，涉及 install、desktop、gamepad、vdisplay 等 desktop 模块引用；
这些底层文件本次未修改，不能将 desktop 特性测试通过视为 headless 已通过。

## 1. 范围与结论

暂不实施 AIDesk 主 UI、Windows/macOS/Linux 后台托管、安装更新和自动部署。
仍包括前台 Runtime 应用的生命周期、CLI/lobby 诊断入口、普通用户桌面会话桥接。

当前已具备可复用的账号设备服务、身份、节点、IPC、心跳和远控基础能力，但尚未达到图中的模块隔离。
优先事项是收口依赖和调用路径，其次补齐统一任务、事件与恢复机制；无需重写 Server、MySQL 或 QUIC/Relay。

本次是源码与清单检查，执行了 `cargo metadata --no-deps --format-version 1 --locked`。
没有执行完整编译、测试或双机桌面验收；以下“已有”表示有实现/测试源码，不代表本次运行验收通过。

## 2. 如何执行“没有连线就不能依赖”

同时检查编译依赖、运行时访问、进程启动、凭据与持久化文件读取。不能只检查 Cargo.toml。
连线表示允许交互；图中部分箭头是状态回传方向，不能直接当成 Rust import 方向。
已有连线也不代表两个模块可以互相 import；实现仍应保持单向、无环。

| 图中的连接 | 允许承担的职责 |
| --- | --- |
| CLI/lobby → Runtime API | 请求、响应、状态订阅；不直接操作 DeviceService、Node 或账号 HTTP |
| Runtime API ↔ 应用生命周期 | 请求协调、启动/停止、健康状态；生命周期不实现第二套账号或远控业务 |
| Runtime API → DeviceService | 账号、设备、身份准备、设备目录；凭据仅由 DeviceService 管理 |
| Runtime API → RcService/Node | 节点、路由、控制授权、远控任务；不暴露 rc 私有协议给普通客户端 |
| DeviceService ↔ aidesk-server | 账号设备 HTTP 协议 |
| aidesk-server ↔ MySQL | 业务数据、会话、设备在线记录 |
| Viewer ↔ RcService/Node | 桌面会话协商、输入/画面、会话状态；不依赖 DeviceService 或数据库 |
| 本端 Node ↔ 对端 Node | 既有 QUIC 通道与授权协议 |
| Node ↔ Relay ↔ 对端 Node | 可选中继；不依赖账号服务或 MySQL |

Runtime API 与生命周期是同一个应用的不同逻辑模块，可由应用装配入口建立关联。
DeviceService 与 RcService 之间的身份配置和账号成员识别，必须经 Runtime 协调转交，不能直接互相调用。
图中折线是 Node 到 Relay 的连接，不是 MySQL 到 Relay。

公共契约应归属于现有 API/模块的接口部分，而不是新增一个能被所有模块任意访问的“公共业务层”。
DTO 不包含 DeviceService、Node、数据库连接、账号 token、私钥或任意签名能力。
若坚持包级可达关系也必须与图完全一致，应把契约作为现有模块的子包记录在依赖白名单中。

## 3. 已确认的边界偏差

### 3.1 RcService 直接依赖 DeviceService：必须拆除

证据：`crates/aidesk-rc/Cargo.toml` 的生产依赖包含 aidesk-device；
`crates/aidesk-rc/src/lib.rs` 使用 DeviceIdentity、LocalDeviceInfo，并自行加载身份文件。

调整：RcService 定义自己的最小 NodeStartConfig，包含现有底层需要的身份引用和预期 endpoint。
Runtime 从 DeviceService 获取已准备的身份后转换传入。RcService 可验证启动后身份匹配，
不得创建另一套 AIDesk 身份、读取账号凭据或导入 aidesk-device。
初期可沿用底层必须的 key_path；将路径暴露范围限制在 Runtime 装配与 rc 适配内部，
普通 CLI 和 Viewer 不再通过 DeviceIdentity::load 读取私钥来建立客户端。

### 3.2 CLI 绕过 Runtime API：必须统一

证据：`apps/aidesk-runtime/src/main.rs` 直接构造 DeviceService 处理登录及设备命令；
`src/terminal.rs::prepare` 自行恢复账号并访问服务端查设备。
因此 CLI 与已运行 Host 可以使用不同 server 配置、不同瞬时账号状态。

调整：所有日常业务命令使用 RuntimeClient。设备码解析、账号验证、操作编排均在 Host 完成。
客户端先读取 runtime.info，显示真实 Host 的账号服务地址；参数冲突应明确报错。
默认要求 Host 已运行；若支持便捷启动，只允许启动同一个 Runtime 入口并等待就绪，
不能另起一个临时 DeviceService。初始化身份属于 Runtime bootstrap，不放回普通 CLI 业务路径。

### 3.3 远控入口依赖底层协议：需要封装

证据：`src/command.rs` 调用 aidesk_rc::embedded 的 exec/shell/copy/windows/shot/ui；
`src/ipc.rs` 同时承载 JSON 与制表符命令；aidesk-rc 公开重导出 remote_control::embedded。

调整：保留旧协议为内部兼容通道，提供类型化的 Runtime 远控 API。
逐项迁移命令，最后把 embedded 类型、超时规则和协议字符串限制在 rc/Viewer 内部适配器。
终端、文件与桌面大流量数据不应塞入单次 JSON 响应，采用任务 ID、独立受控流及有界输出。

### 3.4 lobby 拥有节点生命周期：需要迁移

证据：`src/lobby/node.rs` 在无法附着时直接 Host::start，退出时停止自己拥有的 Host。
已有“附着大厅不停止既有 Host”的测试，说明目前 ownership 规则已有基础。

调整：Runtime 应用入口独占节点启动/停止。lobby 只持有 API 客户端。
便捷启动可保留，但通过 Runtime 启动器完成；启动器属于生命周期模块，不让 lobby 依赖其内部实现。
关闭诊断窗口与停止 Runtime 必须是两种明确操作。

### 3.5 底层知道上层内部启动命令：需要反转回调

证据：`third_party/remote-control/apps/remote-control/src/embedded.rs::open_terminal`
使用 current_exe 和 `__rc-shell` 组装上层进程启动参数。
这是运行时契约耦合，即使底层 Cargo 没有 aidesk-runtime 依赖也成立。

调整：由 Viewer/rc 适配层暴露“请求打开终端/子窗口”的宿主回调，
Runtime 提供实际启动实现。通用 rc 不硬编码 adrt 子命令、平台安装位置或账号规则。
迁移时保留现有分屏、终端和音频入口的行为验证，不能只删除内部命令。

## 4. 各模块还需完善什么

| 模块 | 已有基础 | 本阶段需要补齐 |
| --- | --- | --- |
| Runtime API | 账号设备 JSON v1、请求 ID、错误映射、发现文件、鉴权、大小限制 | 类型化远控 API、任务查询/取消、事件订阅、能力协商、独立客户端契约 |
| Runtime 应用/生命周期 | Host 启停、身份锁、重复启动保护、失败清理、心跳统一 ownership | 明确状态机、节点/IPC 健康监测、异常恢复、组件重绑定、有界排空与停止 |
| DeviceService | 账号、分页设备目录、本地身份、凭据存储、撤销处理 | 清除 CLI 旁路、通过 API 输出可订阅状态、明确网络失败时缓存与成员识别策略 |
| RcService/Node | 节点与现有授权、路由、终端文件桌面底座、临时账号成员同步 | 移除 aidesk-device 依赖、最小稳定适配接口、任务/会话状态导出、限制底层类型泄漏 |
| Viewer/桌面会话 | 原生查看器、内部子进程、主线程运行、已有桌面能力 | 最小会话桥接契约、关闭/断线/异常回收、能力和权限反馈、终端/子窗口回调 |
| CLI/lobby | 命令集、IPC 附着、大厅账号目录 | 仅调用统一 API、同一配置来源、显示真实 Runtime 状态、移除直接业务实例与节点 ownership |
| aidesk-server/MySQL | 账号设备接口、挑战、会话、在线判定、迁移和数据库测试源码 | 固定与 DeviceService 的协议兼容测试，验证异常/撤销/解绑/分页及并发一致性 |
| Relay | 薄封装复用 rc-relay | 直连与强制中继验收、故障诊断；保持与账号服务、MySQL 独立 |

图中的“已完成”更适合解释为基础能力已接入，不能作为模块边界已收口的结论。
尤其 Runtime 生命周期并非从零建设：Host 和 Heartbeat 已实现其中一部分。

## 5. 推荐结构与边界

建议将逻辑边界逐步落实到包边界，命名可以调整：

- Runtime API 契约/客户端：仅版本、DTO、错误、IPC 客户端；不依赖业务实现或 rc。
- Runtime 核心：API 调度、任务、状态、事件；经各服务的接口访问 DeviceService 与 RcService。
- Runtime 应用装配：对应图中的生命周期，创建核心、绑定句柄、管理启动/停止和监督。
- CLI/lobby 入口：只依赖 API 客户端和展示适配。lobby 若仍复用 rc 原生窗口，应将展示适配单独隔离，
  不得以复用窗口为由获得 Node、账号客户端或生命周期句柄。
- aidesk-device：保持账号与身份职责，无 aidesk-rc、Server 实现或数据库依赖。
- aidesk-rc：仅 rc 适配、通用配置和会话能力，无 aidesk-device 或 Runtime 实现依赖。
- Viewer 桥接：仅依赖 rc 会话契约。宿主启动回调由装配层注入，不形成反向 import。

装配入口对各实现的构造依赖应作为生命周期装配职责明确登记；业务模块间仍严格按图交互。
如果将装配入口的构造依赖也视作禁止连线，应改用 API 层的工厂/句柄转交，不能暗中增加直连。
不建议为了规避检查而把所有实现塞回同一个 crate。

## 6. 分阶段实施

### P0：冻结边界与拆掉横向依赖

1. 登记生产依赖白名单、接口职责与状态所有者，区分测试依赖和生产依赖。
2. RcService 改为自己的配置输入，移除 aidesk-device 依赖；保持身份不变、重复节点拒绝、重启释放锁。
3. 抽出 API 契约与 RuntimeClient，保持当前 v1 兼容，不在同一变更中重写远控协议。
4. 新增依赖检查：直接依赖、底层类型重导出、入口层越界 import、底层硬编码上层命令。

验收：RcService 单独构建不包含 aidesk-device；DeviceService 不包含 rc；Server 和 Relay 不引入 Runtime。

### P1：账号与设备入口统一

1. CLI 登录/退出/设备命令迁移至 Runtime API。
2. 设备码解析移到 Host；删除 terminal::prepare 的 HTTP 旁路。
3. lobby 只附着 Runtime，便利启动由统一 Runtime 启动入口完成。
4. 账号成员同步移到明确的 Runtime 协调职责；不让 DeviceService 持有 RcService。

验收：CLI/lobby 不读取账号 token，不直接访问账号 HTTP；API、CLI 和大厅看到同一身份、账号和设备目录。
当 Host 使用服务器 A、CLI 参数为 B 时，明确拒绝冲突或按约定显式使用 Host A，不产生混用。

### P2：统一远控任务和事件

建议接口：remote.exec、remote.copy、remote.desktop.open、task.get/list/cancel、session.list/close。
最终名字和参数在接口设计时冻结。

任务状态：queued → running → succeeded/failed/cancelled；事件带 task_id、递增序号、时间与状态。
流式输出有大小上限和背压，文件进度通过事件传递；长任务不占用账号操作串行锁。
订阅支持 snapshot+后续事件，断线通过序号补偿或明确要求重取快照；慢消费者不能阻塞 Host。
取消必须到达实际工作者，不只是修改任务表；客户端退出后任务继续还是终止按任务类型定义。

写请求超时可能已执行；当前 id 只关联响应，不提供去重。
先为有副作用的任务定义请求去重、结果查询和有限保留策略，再支持自动重试。
首期不承诺进程崩溃后的任务继续执行，重启后将无法恢复的运行任务标记为中断。

验收：命令失败、取消、断线、重连、输出超限均可查询终态；兼容旧远控路径，逐项切换。

### P3：前台 Runtime 恢复与用户会话桥接

1. Runtime 状态：starting、ready、degraded、recovering、stopping、stopped。
2. 区分账号服务器离线与 Node 故障；账号网络失败不应反复重启 Node，IPC 失败也不能继续宣称完全就绪。
3. Node 重建后替换请求句柄、账号成员同步回调和 IPC 引用，避免客户端继续命中已停止节点。
4. 设置重启退避和上限；正常停止拒绝新任务，有界排空、关闭会话并清理发现文件。
5. Viewer 只获得会话所需的最小描述/能力，不持有账号凭据；覆盖用户未登录桌面、权限不足、
   显示器变化、断线和子进程崩溃等反馈。系统服务跨用户会话桥接仍不在本阶段实施。

验收：Viewer 退出不停止 Runtime；Node 异常有明确状态且能恢复；重复启动不覆盖活跃发现文件。

### P4：链路回归与依赖门禁

复用现有测试，再补高价值跨边界场景，不重复堆积只镜像实现的单元测试。

| 场景 | 必须验证 |
| --- | --- |
| 未登录且账号服务不可达 | 本机身份与 Node 可初始化，远控仍遵循 rc 自身授权策略 |
| 同账号双设备 | 目录同步仅识别成员，不等同自动允许控制 |
| 退出、换账号、解绑、会话撤销 | 成员识别清理；既有 rc 信任/连接按单独且公开的策略处理 |
| 账号服务/MySQL 不可用 | 清晰降级；已授权既有 Node 通信不被误当数据库故障重启 |
| 直连与强制中继 | 连接、授权、exec、文件及桌面会话分别验收 |
| 双 Host 与 lobby 重复启动 | 同身份单拥有者，附着方不能停止拥有者 |
| Node/Viewer 异常退出 | 任务终态、状态事件、句柄替换、资源回收正确 |
| 客户端超时后重试写请求 | 不重复执行；或明确返回状态不确定并要求查询 |
| Windows/macOS/Linux 用户桌面 | 按平台分别记录真实画面、输入、剪贴板及权限验收，不以握手成功代替画面验收 |

依赖门禁使用 Cargo metadata 解析本地生产依赖，并检查默认/headless/desktop 等特性组合。
检查测试专用依赖时单独归类；Server 的 dev-dependency aidesk-device 用于接口测试，不应误报为生产反向依赖。
同时审查 HTTP、文件读取、进程启动、回调等运行时越界，不能用一个底层重导出绕过门禁。

## 7. 完成标准

完成 P0/P1 后可称“模块边界与账号入口收口”；完成 P2/P3/P4 后，
才能称“除主 UI、平台后台托管与安装部署之外，图中 Runtime 能力闭环”。
应按每阶段独立变更推进，保留现有 CLI 行为回归并明确兼容期，不建议一次性整体重构。
