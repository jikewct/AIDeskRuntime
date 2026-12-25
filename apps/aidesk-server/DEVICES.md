# 设备注册与账号绑定

第二阶段由服务端维护设备目录和唯一归属。每台设备同时绑定一个账号，账号可以绑定多台设备。
所有设备接口都使用第一阶段登录获得的 Bearer token，并实时检查账号与会话状态。

## 标识与数据库

| 标识 | JSON 格式 | 用途 |
| --- | --- | --- |
| `id` | 十进制字符串 | 数据库主键和分页游标 |
| `device_code` | 固定 10 位数字字符串，保留前导零 | 展示、输入和查询 |
| `endpoint_id` | 64 个小写十六进制字符 | iroh 设备公钥 |

新增 migration 创建 devices、user_devices 和 device_challenges。
device_code、endpoint_id 分别具有唯一约束，user_devices 的 device_id 主键确保单一归属。
数字码由后台随机分配，碰撞时重试。数字码用于定位，不作为访问凭证。

## 注册流程

先申请挑战。

```http
POST /api/v1/devices/challenges
Authorization: Bearer <account-token>
Content-Type: application/json

{"endpoint_id":"<64-hex-public-key>"}
```

成功返回 201，包括 challenge_id、message、expires_in。挑战有效期为 300 秒。
message 的 UTF-8 字节使用固定格式，末尾没有额外换行。

```text
aidesk/device-registration/v1
<challenge_id>
<user_id>
<canonical-endpoint-id>
```

客户端核对域前缀与本机公钥，使用 DeviceService 管理的本机私钥签名服务端 message，
后续 Node 也应复用这份密钥，不额外生成签名专用身份，也不上传 device.key。
客户端由 aidesk-device 的 DeviceService 初始化并管理本机密钥，核对账号、挑战和公钥后签名，
见 [客户端说明](../../crates/aidesk-device/README.md)。
iroh-base 的调用形式如下，secret_key 必须对应申请挑战的 EndpointId。

```rust
let signature = secret_key.sign(message.as_bytes());
let signature_bytes = signature.to_bytes();
```

将 64 字节签名编码成 128 个十六进制字符后提交。

```http
POST /api/v1/devices/register
Authorization: Bearer <account-token>
Content-Type: application/json

{
  "challenge_id": "<64-hex-challenge>",
  "signature": "<128-hex-signature>",
  "name": "工作电脑",
  "platform": "macos",
  "runtime_version": "0.1.0"
}
```

成功返回 200 和设备资料，包含 id、device_code、endpoint_id、name、platform、
runtime_version、created_at、bound_at，时间使用 UTC。
平台允许 windows、macos、linux、android、ios、ohos、unknown。
名称和版本去除首尾空白，最多 64 个字符，不接受空值和控制字符。

服务端使用 iroh-base 校验签名。挑战绑定账号和公钥，注册、绑定、元数据更新以及挑战消耗
在一个事务中完成。校验失败、挑战过期或跨账号使用均不会注册设备。

- 同一账号和公钥使用新挑战再次注册，保留设备 ID 和数字码，并更新注册元数据。
- 已成功消耗的挑战不能重放；请求结果不明确时，可查询设备列表或申请新挑战再注册。
- 公钥已绑定其他账号时返回 409，不覆盖已有归属或元数据。
- 并发注册使用数据库唯一约束和行锁，保证一个公钥对应一条设备记录及一个当前归属。

## 查询与管理

| 方法与路径 | 作用 |
| --- | --- |
| `GET /api/v1/devices` | 当前账号设备列表 |
| `GET /api/v1/devices/{device_code}` | 当前账号的设备详情 |
| `PATCH /api/v1/devices/{device_code}` | JSON `{"name":"新名称"}`，修改显示名称 |
| `DELETE /api/v1/devices/{device_code}/binding` | 解除当前账号绑定，成功返回 204 |

列表返回 `{"devices":[...],"next_cursor":null}`。
默认每页 50 台，limit 允许 1～100。next_cursor 非空时，作为下一次 after_id 参数。

```text
/api/v1/devices?limit=20&after_id=123
```

详情、修改和解绑对其他账号的设备统一返回 404。
解绑保留 devices 记录及数字码，原账号无法继续通过设备管理 API 读取或修改该设备。
设备持有人可以通过新的账号登录和私钥挑战重新绑定，仍保留原数字码。
解绑不会撤销该账号所有登录会话，也尚未接入 rc 现有连接的关闭流程。

状态码包括参数或挑战错误 400、登录失效 401、签名错误 403、设备不可见 404、归属冲突 409。
第五阶段已增加下述心跳与在线判定。当前没有独立长期设备凭据或远程连接授权下发，
账号归属也尚未接入 rc 准入策略。注册 challenge 记录暂时保留。

## 心跳与在线状态

```text
POST /api/v1/devices/{device_code}/heartbeat/challenges
POST /api/v1/devices/{device_code}/heartbeat
```

两者均要求当前有效的账号 Bearer token 和设备归属。第一步无需请求体，
返回 challenge_id、message、expires_in=60；第二步提交 challenge_id 和设备私钥的 signature，
格式与注册签名相同。签名消息为 UTF-8，末尾无换行：

```text
aidesk/device-heartbeat/v1
<challenge_id>
<user_id>
<device_code>
<canonical-endpoint-id>
```

客户端验证上述完整上下文后才签名。服务端校验实际设备公钥，挑战仅用一次，
注册和心跳挑战不能混用。挑战还关联当前绑定代次，解绑后即使重新绑定同一账号也无法消费旧心跳挑战。
挑战发放和提交均按设备、绑定顺序加锁，与设备管理保持一致。
申请挑战时分批清理已过期的心跳挑战，避免正常心跳长期积累记录。

成功心跳返回设备资料，并以服务端 UTC 时间更新当前绑定的 last_seen_at。
账号设备 API 和管理员设备列表均新增 last_seen_at（可为空）和 online（布尔值）。
最近 90 秒收到心跳，且该次心跳使用的账号会话仍有效、账号仍启用时 online=true。
初始注册不视为在线；解绑清除当前绑定的心跳状态，重新绑定后需重新报到。
注销、过期或禁用会话后，在线判定随查询失效。多个进程向同一设备报到时，以最后一个成功心跳的会话为准。
不需要后台离线扫描任务，查询时计算状态；停止心跳后自动超时离线。

网页设备目录在可见状态每 30 秒刷新一次，展示在线、离线和最近心跳时间。
这是 Runtime 报到状态，不代表 rc Node 已启动，也不保证远程连接可用。

## 测试

```bash
cargo test -p aidesk-server --locked
# 专用 MySQL 实例，账号需要 CREATE/DROP DATABASE 权限
cargo test -p aidesk-server --test devices_mysql --locked -- --ignored
cargo test -p aidesk-server --test heartbeat_mysql --locked -- --ignored
```

真实数据库测试使用 AIDESK_TEST_DATABASE_URL，创建并清理随机测试数据库。
覆盖错误签名、账号隔离、过期和重放、同公钥并发注册、同挑战并发提交、
跨账号争抢、分页、重命名、解绑与重新绑定，以及禁用账号和撤销会话。
