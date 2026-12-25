use rc_proto::proto::Msg;

/// Fixed wire fixtures catch protocol changes even when encode and decode
/// change together. Msg::encode includes the length prefix; decode excludes it.
#[test]
fn heartbeat_wire_format_is_compatible() {
    let timestamp = 0x0102_0304_0506_0708;
    let cases = [
        (
            Msg::Ping { t_us: timestamp },
            [0, 0, 0, 9, 8, 1, 2, 3, 4, 5, 6, 7, 8],
        ),
        (
            Msg::Pong { t_us: timestamp },
            [0, 0, 0, 9, 9, 1, 2, 3, 4, 5, 6, 7, 8],
        ),
    ];

    for (message, expected_frame) in cases {
        assert_eq!(
            message.encode(),
            expected_frame,
            "heartbeat tag, length prefix, or timestamp byte order changed for {message:?}"
        );

        let payload = &expected_frame[4..];
        assert_eq!(
            Msg::decode(payload).expect("the known heartbeat payload must decode"),
            message,
            "the known heartbeat payload decoded to a different message"
        );

        for len in 0..payload.len() {
            assert!(
                Msg::decode(&payload[..len]).is_err(),
                "truncated heartbeat payload of {len} bytes was accepted for {message:?}"
            );
        }
    }
}
