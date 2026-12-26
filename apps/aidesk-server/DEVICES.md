# 设备注册、在线状态与账号绑定

设备身份和账号登录相互独立。未登录设备凭本机私钥注册并获取设备码；账号只负责设备归属和管理。
设备码用于定位，不是访问凭证。账号成员关系不替代远控授权。

## 标识与数据库

| 标识 | JSON 格式 | 用途 |
| --- | --- | --- |
| `id` | 十进制字符串 | 数据库主键和分页游标 |
| `device_code` | 固定 10 位数字字符串，保留前导零 | 展示、输入和查询 |
| `endpoint_id` | 64 个小写十六进制字符 | iroh 设备公钥 |

`devices` 独立保存设备身份、稳定设备码和 `last_seen_at`；`user_devices` 可选地关联一个账号。
`device_challenges.user_id` 为 NULL 时表示设备身份挑战，非 NULL 时表示账号绑定或旧版账号心跳挑战。
更新服务端会自动应用 `202612260001_independent_devices.sql`，新增设备在线时间并允许无账号挑战。

## 未登录设备注册

申请挑战，不发送 Authorization 头：

```http
POST /api/v1/devices/challenges
Content-Type: application/json

{"endpoint_id":"<64-hex-public-key>"}
```

成功返回 201 和 `challenge_id`、`message`、`expires_in=300`。message 为以下 UTF-8 字节，末尾无换行：

```text
aidesk/device-registration/v2
<challenge_id>
<canonical-endpoint-id>
```

客户端必须先核对完整上下文，再用该设备私钥签名，提交 128 个十六进制字符的签名：

```http
POST /api/v1/devices/register
Content-Type: application/json

{
  "challenge_id": "<64-hex-challenge>",
  "signature": "<128-hex-signature>",
  "name": "工作电脑",
  "platform": "macos",
  "runtime_version": "0.1.0"
}
```

成功返回 200 和设备资料，包括 `device_code`、`endpoint_id`、`online`、`last_seen_at`；
设备身份响应的 `bound_at` 固定为 null，不披露账号绑定资料，也不创建或修改账号归属。
同一公钥重复注册、重启或切换账号均保留服务端分配的设备 ID 和设备码。
重新注册更新平台和版本，但保留已有设备名称；账号重命名不会被启动时的默认名称覆盖。
初始注册不视为在线，需要发送设备心跳。

平台允许 windows、macos、linux、android、ios、ohos、unknown。
名称和版本去除首尾空白，最多 64 个字符，不接受空值和控制字符。
挑战只能消费一次，签名错误、过期或重放不会写入设备；并发注册由唯一约束和行锁保证身份及设备码唯一。

## 设备心跳

以下两个请求均不发送 Authorization 头，也不要求设备已绑定账号：

```text
POST /api/v1/devices/{device_code}/heartbeat/challenges
POST /api/v1/devices/{device_code}/heartbeat
```

第一步无需请求体，返回有效期 60 秒的挑战：

```text
aidesk/device-heartbeat/v2
<challenge_id>
<device_code>
<canonical-endpoint-id>
```

第二步提交 `{"challenge_id":"...","signature":"..."}`。客户端核对上述完整上下文后签名；
服务端验证设备私钥持有证明、挑战用途、设备、有效期和一次性消费，再更新 `devices.last_seen_at`。
成功返回设备身份资料，`bound_at` 为 null。不同设备或用途的挑战不能混用。
设备最近 90 秒报到即在线，退出账号、会话过期、账号禁用或解绑不改变设备身份及设备心跳。
停止报到后查询时自然判定离线，不需要后台离线扫描。挑战发放时分批清理过期记录。

## 账号绑定与管理

需要绑定设备时，对上述注册挑战及提交请求都发送当前账号的 `Authorization: Bearer <token>`。
此路径保留原有账号绑定协议，挑战消息为：

```text
aidesk/device-registration/v1
<challenge_id>
<user_id>
<canonical-endpoint-id>
```

账号绑定必须同时证明有效账号会话和设备私钥持有权，不能用匿名设备挑战创建绑定。
新账号绑定已有匿名设备时复用原设备码；同一设备只能绑定一个账号，归属冲突返回 409。
绑定响应的 `bound_at` 为 UTC 时间。Runtime 的 `adrt bind-device --name "我的设备"` 使用此流程。
传入无效的 Authorization 头会返回 401，不会静默降级到匿名注册或心跳。

以下管理接口仍要求有效账号会话，并仅允许访问该账号绑定的设备：

| 方法与路径 | 作用 |
| --- | --- |
| `GET /api/v1/devices` | 当前账号设备列表 |
| `GET /api/v1/devices/{device_code}` | 当前账号的设备详情 |
| `PATCH /api/v1/devices/{device_code}` | JSON `{"name":"新名称"}`，修改显示名称 |
| `DELETE /api/v1/devices/{device_code}/binding` | 解除账号绑定，返回 204 |

列表返回 `{"devices":[...],"next_cursor":null}`，默认每页 50 台，limit 允许 1～100。
next_cursor 非空时作为下次 after_id，例如 `/api/v1/devices?limit=20&after_id=123`。
其他账号的设备详情、修改和解绑统一返回 404。
解绑只删除账号关联，不删除设备身份、设备码或设备在线状态；重新绑定需要设备私钥及目标账号会话。

## 旧客户端兼容

携带账号 Bearer token 的心跳仍使用 `aidesk/device-heartbeat/v1` 协议，消息包含账号 ID，
挑战关联当前绑定代次，防止解绑后的旧挑战被再次使用。这条兼容路径仍要求有效账号会话和设备归属。
查询在线状态时兼容旧心跳；新版 Runtime 始终使用独立设备心跳，其在线状态不依赖账号。

状态码包括参数或挑战错误 400、账号登录失效 401、签名错误 403、设备不存在或不可见 404、归属冲突 409。
网页目录与在线状态不保证已建立远控连接或授予控制权限。

## 测试

```bash
cargo test -p aidesk-server --locked
# 专用 MySQL 实例，账号需要 CREATE/DROP DATABASE 权限
cargo test -p aidesk-server --test devices_mysql --locked -- --ignored
cargo test -p aidesk-server --test heartbeat_mysql --locked -- --ignored
cargo test -p aidesk-server --test independent_devices_mysql --locked -- --ignored
cargo test -p aidesk-server --test device_client_mysql --locked -- --ignored
```

真实数据库测试使用 AIDESK_TEST_DATABASE_URL，创建并清理随机测试数据库。
覆盖未登录注册、稳定设备码、设备心跳、账号绑定、错误签名、用途隔离、过期和并发重放、
跨设备与跨账号使用、解绑、退出和重启，以及旧客户端兼容。
