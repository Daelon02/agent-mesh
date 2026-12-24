use core_domain::{EdgeId, EdgeMode, MessageId, MessageOrigin};
use uuid::Uuid;

#[test]
fn key_identifies_one_message_on_one_edge() {
    let key = |message, edge| {
        MessageOrigin::Forwarded {
            source_message_id: MessageId(Uuid::from_u128(message)),
            source_edge_id: EdgeId(Uuid::from_u128(edge)),
        }
        .delivery_key()
    };

    assert_eq!(MessageOrigin::Direct.delivery_key(), None);
    assert_eq!(key(1, 2), key(1, 2));
    assert_ne!(key(1, 2), key(1, 3));
    assert_ne!(key(1, 2), key(3, 2));
}

#[test]
fn only_auto_routes_below_the_hop_limit() {
    let mode = EdgeMode::Auto { max_hops: 2 };
    assert!(mode.allows_auto_delivery(1));
    assert!(!mode.allows_auto_delivery(2));
    assert!(!EdgeMode::Auto { max_hops: 0 }.allows_auto_delivery(0));
    assert!(!EdgeMode::Manual.allows_auto_delivery(0));
    assert!(!EdgeMode::RequireApproval.allows_auto_delivery(0));
}
