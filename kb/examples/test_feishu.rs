use reqwest;
use serde_json::json;

#[tokio::main]
async fn main() {
    let client = reqwest::Client::new();
    let app_id = std::env::var("FEISHU_APP_ID").expect("set FEISHU_APP_ID");
    let app_secret = std::env::var("FEISHU_APP_SECRET").expect("set FEISHU_APP_SECRET");

    // 1. Get tenant_access_token
    let tenant_resp = client
        .post("https://open.feishu.cn/open-apis/auth/v3/tenant_access_token/internal")
        .json(&json!({"app_id": app_id, "app_secret": app_secret}))
        .send()
        .await
        .unwrap();

    let tenant_data: serde_json::Value = tenant_resp.json().await.unwrap();
    let tenant_access_token = tenant_data["tenant_access_token"].as_str().unwrap();

    // 2. Get a specific user to see avatar structure
    let users_resp = client
        .get("https://open.feishu.cn/open-apis/contact/v3/users/ou_ca614e69a57df3e9c40e92ded39531e4")
        .header("Authorization", format!("Bearer {}", tenant_access_token))
        .query(&[("user_id_type", "open_id")])
        .send()
        .await
        .unwrap();

    let users_data: serde_json::Value = users_resp.json().await.unwrap();
    println!("User detail: {}", serde_json::to_string_pretty(&users_data).unwrap());
}