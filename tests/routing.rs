use relay::protocol::{parse_context_size, parse_route_tokens, RouteOptions, MAX_CONTEXT};

fn tokens(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

#[test]
fn context_sizes_use_binary_units() {
    assert_eq!(parse_context_size("256k"), Some(256 * 1024));
    assert_eq!(parse_context_size("256K"), Some(256 * 1024));
    assert_eq!(parse_context_size("1m"), Some(1024 * 1024));
    assert_eq!(parse_context_size(" 1M "), Some(1024 * 1024));
    assert_eq!(parse_context_size("131072"), Some(131072));
    assert_eq!(parse_context_size(&MAX_CONTEXT.to_string()), Some(MAX_CONTEXT));
}

#[test]
fn context_sizes_reject_garbage() {
    assert_eq!(parse_context_size(""), None);
    assert_eq!(parse_context_size("k"), None);
    assert_eq!(parse_context_size("0"), None);
    assert_eq!(parse_context_size("256kb"), None);
    assert_eq!(parse_context_size("abc"), None);
    assert_eq!(parse_context_size(&(MAX_CONTEXT + 1).to_string()), None);
    assert_eq!(parse_context_size(&format!("{}k", MAX_CONTEXT / 1024 + 1)), None);
}

#[test]
fn route_tokens_control_speed_and_floor() {
    assert_eq!(parse_route_tokens(&tokens(&[])).unwrap(), RouteOptions::default());
    // A bare route carries no explicit speed preference token.
    assert!(!parse_route_tokens(&tokens(&[])).unwrap().pref_explicit);
    assert!(!parse_route_tokens(&tokens(&["256k"])).unwrap().pref_explicit);
    // fast/slow tokens make the preference explicit.
    let fast = parse_route_tokens(&tokens(&["fast"])).unwrap();
    assert!(!fast.slowest && fast.pref_explicit);
    let slow = parse_route_tokens(&tokens(&["slow"])).unwrap();
    assert!(slow.slowest && slow.pref_explicit);
    assert!(parse_route_tokens(&tokens(&["SLOW"])).unwrap().slowest);
    let options = parse_route_tokens(&tokens(&["fast", "256k"])).unwrap();
    assert!(!options.slowest);
    assert!(options.pref_explicit);
    assert_eq!(options.min_context, 256 * 1024);
    let options = parse_route_tokens(&tokens(&["1m", "slow"])).unwrap();
    assert!(options.slowest);
    assert!(options.pref_explicit);
    assert_eq!(options.min_context, 1024 * 1024);
    assert!(parse_route_tokens(&tokens(&["a", "b", "c"])).is_none());
    assert!(parse_route_tokens(&tokens(&["256kb"])).is_none());
}

#[test]
fn own_token_restricts_routing_and_ranks_like_fast() {
    // Own-servers-only endpoint (Doug, Dec 25 2026): the `own` token flags
    // own-only eligibility and carries the same speed preference as `fast`.
    let own = parse_route_tokens(&tokens(&["own"])).unwrap();
    assert!(own.own_only);
    assert!(!own.slowest && own.pref_explicit);
    assert_eq!(own.min_context, 0);
    // Case-insensitive like every other token.
    assert!(parse_route_tokens(&tokens(&["OWN"])).unwrap().own_only);
    // Two-token combos stay valid: own+fast, slow+own, own+context floor.
    let fast = parse_route_tokens(&tokens(&["own", "fast"])).unwrap();
    assert!(fast.own_only && fast.pref_explicit && !fast.slowest);
    let slow = parse_route_tokens(&tokens(&["own", "slow"])).unwrap();
    assert!(slow.own_only && slow.pref_explicit && slow.slowest);
    let floored = parse_route_tokens(&tokens(&["own", "256k"])).unwrap();
    assert!(floored.own_only);
    assert_eq!(floored.min_context, 256 * 1024);
    // Three tokens stay rejected: /own/fast/256k/ is a 404.
    assert!(parse_route_tokens(&tokens(&["own", "fast", "256k"])).is_none());
    // Every other route keeps own_only false.
    assert!(!parse_route_tokens(&tokens(&[])).unwrap().own_only);
    assert!(!parse_route_tokens(&tokens(&["fast"])).unwrap().own_only);
    assert!(!parse_route_tokens(&tokens(&["slow"])).unwrap().own_only);
    assert!(!parse_route_tokens(&tokens(&["256k"])).unwrap().own_only);
}
