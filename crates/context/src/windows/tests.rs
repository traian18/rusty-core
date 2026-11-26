use super::*;

#[test]
fn the_window_follows_the_requests_model() {
    let windows = ModelWindows::new(Some(400_000)).with_models([("small".to_string(), 32_000)]);
    assert_eq!(windows.window_for(Some("small")), Some(32_000));
    assert_eq!(windows.window_for(Some("other")), Some(400_000));
    assert_eq!(windows.window_for(None), Some(400_000));
}

#[test]
fn a_reported_window_only_ever_shrinks_the_declared_one() {
    let windows = ModelWindows::new(Some(128_000));
    windows.learn(Some("m"), 64_000);
    windows.learn(Some("m"), 96_000);
    assert_eq!(windows.window_for(Some("m")), Some(64_000));
    assert_eq!(windows.window_for(Some("other")), Some(128_000));
    windows.learn(Some("other"), 900_000);
    assert_eq!(windows.window_for(Some("other")), Some(128_000));
}

#[test]
fn an_unknown_window_is_learned() {
    let windows = ModelWindows::new(None);
    assert_eq!(windows.window_for(None), None);
    windows.learn(None, 8_192);
    assert_eq!(windows.window_for(None), Some(8_192));
    assert_eq!(windows.window_for(Some("m")), None);
}
