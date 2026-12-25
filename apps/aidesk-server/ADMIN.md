# 网页管理后台

第四阶段提供只读用户与设备目录，内置于 aidesk-server。
HTML、CSS 和 JavaScript 编译到服务端二进制，无需 Node.js、前端构建步骤或独立部署。

## 使用

按 [服务端说明](README.md) 设置 DATABASE_URL，然后初始化管理员并启动：

```bash
cargo run -p aidesk-server --locked -- create-admin --username operator
cargo run -p aidesk-server --locked -- serve
```

浏览器打开 `http://127.0.0.1:8080/admin/`，使用刚创建的管理员账号登录。
公网部署需通过 HTTPS 反向代理，页面和 API 使用同一 origin。
普通注册账号无法登录后台，网页本身不提供管理员创建或提权功能。

- 注册用户：ID、用户名、角色、状态、绑定设备数、注册时间。
- 设备目录：名称、10 位数字码、EndpointId、平台、Runtime 版本、所属用户、注册及绑定时间。
- 点击用户设备数可筛选该用户的设备；“全部设备”清除筛选。
- 全部设备包含已解绑记录，其所属用户和绑定时间为空。
- 每页 25 条，支持下一页、回到首页和刷新；时间显示为浏览器本地时间。

页面会话 token 仅保存在 JavaScript 内存，不写入 localStorage、sessionStorage、cookie 或 URL。
刷新页面或恢复浏览器历史缓存后需重新登录。退出会立即清空本页状态并尝试撤销服务端会话，
若网络失败会提示撤销未确认，原会话仍按有效期到期。
后台不提供用户修改、删除、设备解绑或远程执行操作。
设备目录已显示心跳在线状态与最近报到时间，可见页面每 30 秒刷新；
该状态不保证 rc 远程连接可用，详见 [心跳协议](DEVICES.md#心跳与在线状态)。

## 管理 API

| 方法与路径 | 参数和返回 |
| --- | --- |
| `POST /api/v1/admin/login` | username、password；仅 active 管理员登录，响应格式与普通账号登录一致 |
| `GET /api/v1/admin/users` | after_id、limit；返回 users、next_cursor，用户附带 device_count |
| `GET /api/v1/admin/devices` | after_id、limit、可选 user_id；返回 devices、next_cursor |
| `POST /api/v1/auth/logout` | 撤销当前后台会话，复用已有退出接口 |

查询必须携带 `Authorization: Bearer <token>`，每次检查会话有效性、账号状态和当前管理员角色。
缺失、撤销、过期或禁用会话返回 401，普通用户返回 403。
管理员登录校验角色后才创建会话；普通用户尝试后台登录不会创建会话。
普通登录接口获得的有效管理员 token 也可访问管理 API。
列表接口只返回展示字段，不返回密码哈希、token 或设备私钥。

分页默认 25、允许 1～100，按数据库 ID 升序，以 next_cursor 作为下一次 after_id。
ID、owner_id、数字设备码均使用字符串，EndpointId 使用小写十六进制。
设备 owner_id、owner_username 和 bound_at 可为空，user_id 筛选只返回该用户当前绑定设备。
筛选不存在的用户返回空列表。分页是当前数据的查询结果，不是跨请求的事务快照。

页面资源使用严格 CSP、禁止框架嵌入和 MIME 嗅探；所有响应标记 no-store。
页面通过 textContent 展示数据库文本，不把设备名称等作为 HTML 执行。
后台登录复用既有密码校验与并发限制；公网入口的持续请求限流仍需按服务端说明配置。

## 测试

```bash
# 无数据库：页面资源、响应头和缺失认证拒绝
cargo test -p aidesk-server --test admin_assets --locked
# 专用测试 MySQL：角色隔离、分页、归属、解绑记录、敏感字段、失效会话
export AIDESK_TEST_DATABASE_URL='mysql://test_admin:replace-password@127.0.0.1:3306/mysql'
cargo test -p aidesk-server --test admin_mysql --locked -- --ignored
```

数据库测试自行创建、清理随机测试库，需要 CREATE/DROP DATABASE 权限。

## 阶段记录

| 阶段 | 交付 | 状态 |
| --- | --- | --- |
| 1 | MySQL migration、账号注册登录、管理员初始化 | 已完成 |
| 2 | 设备身份验证、注册绑定、设备查询与解绑 | 已完成 |
| 3 | aidesk-device HTTP 客户端与 DeviceService | 已完成 |
| 4 | 网页后台用户和设备列表 | 已完成 |
| 5 | 心跳、部署配置和集成验证 | 已实现；容器运行验收见 [部署说明](../../deploy/README.md) |
