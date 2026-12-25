# 第三方兼容性测试

按第三方项目分目录，每个目录建立独立 Cargo 测试包。
新增测试包时加入根 workspace 的 members，按需单独执行。

| 目录 | 测试包 | 说明 |
| --- | --- | --- |
| [remote-control](remote-control/README.md) | `aidesk-remote-control-tests` | rc 公共库兼容性 |

普通 cargo test 仅运行 default-members。cargo test --workspace 包含全部第三方测试包。
