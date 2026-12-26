# AIDesk 账号服务

第一阶段提供 MySQL migration、账号注册登录、会话查询和退出，以及管理员初始化命令。
第二阶段已提供设备公钥挑战、注册绑定、列表、重命名和解绑，详见 [设备接口](DEVICES.md)。
第三阶段客户端已接入 [DeviceService 和 Runtime CLI](../../crates/aidesk-device/README.md)。
第四阶段已提供 [网页后台用户与设备列表](ADMIN.md)。
第五阶段已提供设备心跳和 [Docker Compose 部署](../../deploy/README.md)；rc 连接授权尚待后续接入。

## 数据库与启动

创建独立 MySQL 数据库与数据库用户，示例中的密码需要自行替换。

```sql
CREATE DATABASE aidesk CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE USER 'aidesk'@'localhost' IDENTIFIED BY 'replace-with-your-password';
GRANT ALL PRIVILEGES ON aidesk.* TO 'aidesk'@'localhost';
```

从仓库根目录执行。

```bash
export DATABASE_URL='mysql://aidesk:replace-with-your-password@127.0.0.1:3306/aidesk'
cargo run -p aidesk-server --locked -- migrate
cargo run -p aidesk-server --locked -- create-admin --username operator
cargo run -p aidesk-server --locked -- serve
```

管理员命令在终端隐藏输入密码，成功后仅打印用户名和用户 ID。
自动化可使用 `--password-stdin` 从标准输入读取一行密码，避免将密码放入命令参数。
重复创建已存在的用户名会失败，不会把普通账号自动提升为管理员。

serve 和 create-admin 都会先自动应用 migration。省略子命令时默认 serve。
数据库必须预先存在，服务不会创建数据库。migration 使用的数据库账号需要相应建表权限。

| 环境变量 | 默认值 | 用途 |
| --- | --- | --- |
| `DATABASE_URL` | 必填 | MySQL 连接串，密码中的特殊字符需要 URL 编码 |
| `DATABASE_URL_FILE` | 可选 | 从文件读取连接串，与 DATABASE_URL 二选一；用于 Compose secret |
| `AIDESK_BIND` | `127.0.0.1:8080` | HTTP 监听地址 |
| `AIDESK_SESSION_TTL_SECONDS` | `86400` | 会话有效期，允许 60～2592000 秒 |
| `RUST_LOG` | `info` | 日志过滤 |

[.env.example](.env.example) 提供配置示例，程序本身不自动加载 .env 文件。
连接的 MySQL session 使用 UTC 时区，API 时间字符串使用 UTC。
云端可把应用的 HTTP 端口置于 HTTPS 反向代理后，MySQL 通过内网访问。
普通 HTTP 适用于本机联调，真实账号的公网登录应使用 HTTPS。

## HTTP API

| 方法与路径 | 请求 / 响应 |
| --- | --- |
| `GET /health` | 进程存活检查，返回 `{"status":"ok"}`，不代表数据库健康 |
| `GET /ready` | 执行数据库查询的就绪检查，用于容器 healthcheck |
| `POST /api/v1/auth/register` | username、password，成功返回 201 和用户资料 |
| `POST /api/v1/auth/login` | username、password，返回 access_token、token_type、expires_in、user |
| `GET /api/v1/auth/me` | Bearer token，返回当前用户 |
| `POST /api/v1/auth/logout` | Bearer token，撤销当前会话，返回 204 |

```bash
curl --json '{"username":"alice","password":"replace-this-example-password"}' \
  http://127.0.0.1:8080/api/v1/auth/register
curl --json '{"username":"alice","password":"replace-this-example-password"}' \
  http://127.0.0.1:8080/api/v1/auth/login
curl -H "Authorization: Bearer $AIDESK_ACCESS_TOKEN" \
  http://127.0.0.1:8080/api/v1/auth/me
curl -X POST -H "Authorization: Bearer $AIDESK_ACCESS_TOKEN" \
  http://127.0.0.1:8080/api/v1/auth/logout
```

用户名会去除首尾空白并转换成小写，长度为 3～32，仅允许 ASCII 字母、数字、下划线、点和连字符。
密码按原样处理，长度为 12～128 个字符，最多 512 字节，数据库保存带随机盐的 Argon2id 哈希。
注册接口拒绝 role 等未知字段，普通注册固定为 user。
用户 ID 在 JSON 中使用字符串，避免客户端整数精度问题。

会话 token 是 32 个随机字节的十六进制表示，数据库仅保存其 SHA-256 哈希。
每次访问 me/logout 都检查会话过期、撤销状态和用户 active 状态。
退出一个会话不影响同账号其他会话。后台可查看用户状态，暂不提供禁用操作。

错误返回 `{"error":{"code":"...","message":"..."}}`。
参数错误为 400，登录或会话无效为 401，重复用户名为 409，密码工作线程容量满为 429，内部错误为 500。
未知用户和密码错误使用相同登录错误，并执行密码哈希校验。
请求体限制为 4 KiB，响应标记 no-store。服务不记录请求正文、密码或 token。
当前并发密码运算最多 4 个，尚未提供按 IP / 账号的持续请求限流；公网入口应配置访问限流。
过期及撤销的会话保留在数据库中，后续可增加定期清理任务。

设备注册和设备心跳无需登录，使用设备私钥挑战认证；账号绑定和管理另行使用账号会话。
详见 [设备协议](DEVICES.md)。升级服务端会自动应用设备注册拆分 migration，需与新版 Runtime 配套使用。

## 测试

```bash
cargo test -p aidesk-server --locked
```

普通测试不要求 MySQL。真实数据库集成测试默认 ignored，需要显式指定专用测试实例。

```bash
export AIDESK_TEST_DATABASE_URL='mysql://test_admin:replace-password@127.0.0.1:3306/mysql'
cargo test -p aidesk-server --test accounts_mysql --locked -- --ignored
# 设备身份与账号归属
cargo test -p aidesk-server --test devices_mysql --locked -- --ignored
# 客户端通过真实 HTTP 访问服务端与 MySQL
cargo test -p aidesk-server --test device_client_mysql --locked -- --ignored
# 管理员角色隔离、列表分页和设备筛选
cargo test -p aidesk-server --test admin_mysql --locked -- --ignored
# 设备心跳、重放和绑定生命周期
cargo test -p aidesk-server --test heartbeat_mysql --locked -- --ignored
# 未登录设备注册、心跳及账号绑定分离
cargo test -p aidesk-server --test independent_devices_mysql --locked -- --ignored
```

测试账号需要 CREATE/DROP DATABASE 权限。测试每次创建随机名称的 aidesk_test 数据库，
完成或断言失败后清理该数据库，不清空连接串指定的原数据库。
覆盖重复 migration、输入校验、普通注册角色、并发重复注册、密码哈希、登录、独立会话、
退出、过期、禁用用户失效及管理员创建。进程被强制终止时可能留下 aidesk_test 数据库。
