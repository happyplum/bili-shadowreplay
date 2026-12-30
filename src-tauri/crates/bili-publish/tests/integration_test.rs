use bili_publish::account::Account;
use bili_publish::api::parse_user_info_response;

#[test]
fn test_bilibili_user_info_response() {
    let response: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/bilibili_user_info.json")).unwrap();
    let data = &response["data"];
    let user_id = data["mid"]
        .as_i64()
        .expect("user fixture has an integer mid")
        .to_string();
    let user =
        parse_user_info_response(&response, &user_id).expect("should parse fixture user info");

    assert_eq!(user.user_id, user_id);
    assert_eq!(user.user_name, data["name"].as_str().unwrap());
    assert_eq!(user.user_sign, data["sign"].as_str().unwrap());
    assert_eq!(user.user_avatar_url, data["face"].as_str().unwrap());
    assert!(user.user_avatar_url.starts_with("http"));
}

#[test]
fn test_account_creation() {
    let account = Account {
        id: "123456".to_string(),
        csrf: "token123".to_string(),
        cookies: "session=abc123".to_string(),
    };

    assert_eq!(account.id, "123456");
    assert_eq!(account.csrf, "token123");
    assert!(!account.cookies.is_empty());
}

#[test]
fn test_account_default() {
    let account = Account::default();
    assert!(account.cookies.is_empty());
    assert!(account.id.is_empty());
    assert!(account.csrf.is_empty());
}
