use super::*;

#[test]
fn channel_targets_come_only_from_readable_config_never_from_a_mask() {
    // The server's real shape: secrets replaced by `SECRET_MASK`, chat id kept.
    let telegram = json!({
        "type": "telegram",
        "config": { "chat_id": "44719876912", "bot_token": "••••••••" }
    });
    assert_eq!(channel_target(&telegram).as_deref(), Some("4471…912"));
    for channel in [
        json!({"type":"discord","config":{"webhook_url":"••••••••"}}),
        json!({"type":"gotify","config":{"webhook_url":"••••••••","token":"••••••••"}}),
        json!({"type":"webhook","config":{"url":"••••••••","service":"ntfy"}}),
        json!({"type":"telegram","config":{"chat_id":"••••••••"}}),
        json!({"type":"telegram","config":{"chat_id":"  "}}),
        json!({"type":"discord","config":{}}),
    ] {
        assert_eq!(channel_target(&channel), None, "{channel}");
    }
}
