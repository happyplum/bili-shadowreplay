//! Single-request text and vision calls for upload covers.

use crate::config::{LlmConfig, LlmConnection, LlmProvider};
use serde_json::{json, Value};

pub(crate) struct LlmImage {
    pub mime_type: String,
    /// Raw base64 or a data URL.
    pub data: String,
}

pub(crate) async fn llm_prompt(
    config: &LlmConfig,
    preamble: &str,
    prompt: &str,
) -> Result<String, String> {
    llm_prompt_with_images(config, preamble, prompt, &[]).await
}

pub(crate) async fn llm_prompt_with_images(
    config: &LlmConfig,
    preamble: &str,
    prompt: &str,
    images: &[LlmImage],
) -> Result<String, String> {
    complete(
        config.model_connection()?,
        &config.model,
        preamble,
        prompt,
        images,
    )
    .await
}

fn image_media_type(mime_type: &str) -> Result<&'static str, String> {
    match mime_type.trim().to_ascii_lowercase().as_str() {
        "image/png" => Ok("image/png"),
        "image/jpg" | "image/jpeg" => Ok("image/jpeg"),
        "image/gif" => Ok("image/gif"),
        "image/webp" => Ok("image/webp"),
        _ => Err("不支持的图片格式，请使用 PNG、JPEG、GIF 或 WebP".into()),
    }
}

async fn complete(
    connection: LlmConnection<'_>,
    model: &str,
    preamble: &str,
    prompt: &str,
    images: &[LlmImage],
) -> Result<String, String> {
    let ollama = connection.provider == LlmProvider::Ollama;
    let mut body = json!({
        "model": model,
        "stream": false,
        "messages": [
            {"role": "system", "content": preamble},
            {"role": "user", "content": prompt},
        ],
    });
    let mut parts = Vec::with_capacity(images.len() + 1);
    for image in images {
        let data = image
            .data
            .split_once("base64,")
            .map_or(image.data.as_str(), |(_, payload)| payload)
            .trim();
        if data.is_empty() {
            continue;
        }
        let media_type = image_media_type(&image.mime_type)?;
        parts.push(if ollama {
            json!(data)
        } else {
            json!({"type": "image_url", "image_url": {
                "url": format!("data:{media_type};base64,{data}")
            }})
        });
    }
    if !parts.is_empty() {
        let user = &mut body["messages"][1];
        if ollama {
            user["images"] = Value::Array(parts);
        } else {
            parts.insert(0, json!({"type": "text", "text": prompt}));
            user["content"] = Value::Array(parts);
        }
    }

    let endpoint = connection.endpoint;
    let client = reqwest::Client::builder()
        .build()
        .map_err(|_| "无法初始化 AI 请求客户端")?;
    let request = if ollama {
        client.post(format!("{endpoint}/api/chat"))
    } else {
        client
            .post(format!("{endpoint}/chat/completions"))
            .bearer_auth(connection.api_key)
    };
    // Cover warnings are logged and shown to the user. Keep URLs and response bodies private.
    let response = request
        .json(&body)
        .send()
        .await
        .map_err(|_| "AI 请求失败，请检查网络和服务地址")?;
    if !response.status().is_success() {
        return Err(format!(
            "AI 请求失败（HTTP {}）",
            response.status().as_u16()
        ));
    }
    let response = response
        .json::<Value>()
        .await
        .map_err(|_| "AI 服务未返回有效的 JSON")?;
    let content = if ollama {
        &response["message"]["content"]
    } else {
        &response["choices"][0]["message"]["content"]
    };
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect(),
        _ => String::new(),
    };
    if text.trim().is_empty() {
        return Err("AI 服务未返回文本内容".into());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::HeaderMap, routing::post, Json, Router};

    #[test]
    fn cover_image_types() {
        for (mime, expected) in [
            ("image/png", "image/png"),
            (" IMAGE/JPG ", "image/jpeg"),
            ("image/jpeg", "image/jpeg"),
            ("image/gif", "image/gif"),
            ("image/webp", "image/webp"),
        ] {
            assert_eq!(image_media_type(mime).unwrap(), expected);
        }
        for mime in ["image/svg+xml", "image/heic", "image/heif", "image/bmp", ""] {
            assert!(image_media_type(mime).is_err());
        }
    }

    #[tokio::test]
    async fn cloud_adapters_send_chat_completions_with_images_and_bearer_auth() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"], "Bearer fixture-key");
                assert_eq!(body["model"], "fixture-model");
                assert_eq!(
                    body["messages"][0],
                    json!({"role":"system", "content":"挑选封面"})
                );
                let user = &body["messages"][1];
                assert_eq!(user["role"], "user");
                assert_eq!(user["content"][0], json!({"type":"text","text":"候选画面"}));
                assert_eq!(user["content"][1]["type"], "image_url");
                assert_eq!(
                    user["content"][1]["image_url"]["url"],
                    "data:image/png;base64,AA=="
                );
                Json(json!({
                    "id":"fixture","object":"chat.completion","created":0,"model":body["model"],
                    "choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"收到"}}],
                    "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        for provider in [
            LlmProvider::Glm,
            LlmProvider::Kimi,
            LlmProvider::DeepSeek,
            LlmProvider::OpenRouter,
            LlmProvider::OpenAi,
            LlmProvider::Custom,
        ] {
            let result = complete(
                LlmConnection {
                    provider,
                    endpoint: &endpoint,
                    api_key: "fixture-key",
                },
                "fixture-model",
                "挑选封面",
                "候选画面",
                &[LlmImage {
                    mime_type: "image/png".into(),
                    data: "data:image/png;base64,AA==".into(),
                }],
            )
            .await;
            assert_eq!(
                result.unwrap_or_else(|error| panic!("{provider:?}: {error}")),
                "收到"
            );
        }
        server.abort();
    }

    #[tokio::test]
    async fn ollama_uses_raw_images_and_a_plain_text_repair_without_auth() {
        let app = Router::new().route(
            "/local/api/chat",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert!(!headers.contains_key("authorization"));
                assert_eq!(body["model"], "fixture-model");
                assert_eq!(body["stream"], false);
                assert_eq!(
                    body["messages"][0],
                    json!({"role":"system","content":"挑选封面"})
                );
                let user = &body["messages"][1];
                let reply = if user["content"] == "候选画面" {
                    assert_eq!(user["images"], json!(["AA==", "AQ=="]));
                    "需要修复"
                } else {
                    assert_eq!(user, &json!({"role":"user","content":"修复 JSON"}));
                    "已修复"
                };
                Json(json!({"message":{"role":"assistant","content":reply}}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/local/", listener.local_addr().unwrap());
        let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        let config = LlmConfig::default()
            .with_settings(
                "ollama".into(),
                Some(endpoint),
                None,
                "fixture-model".into(),
            )
            .unwrap();
        let images = ["data:image/jpeg;base64,AA==", " ", " AQ== "].map(|data| LlmImage {
            mime_type: "image/jpeg".into(),
            data: data.into(),
        });
        assert_eq!(
            llm_prompt_with_images(&config, "挑选封面", "候选画面", &images)
                .await
                .unwrap(),
            "需要修复"
        );
        assert_eq!(
            llm_prompt(&config, "挑选封面", "修复 JSON").await.unwrap(),
            "已修复"
        );
        server.abort();
    }

    #[tokio::test]
    async fn cloud_errors_do_not_echo_sensitive_response_data() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["messages"][1]["content"], "修复 JSON");
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    "fixture-key: 修复 JSON",
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1/", listener.local_addr().unwrap());
        let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        let config = LlmConfig::default()
            .with_settings(
                "custom".into(),
                Some(endpoint),
                Some("fixture-key".into()),
                "fixture-model".into(),
            )
            .unwrap();
        let error = llm_prompt(&config, "挑选封面", "修复 JSON")
            .await
            .unwrap_err();
        assert_eq!(error, "AI 请求失败（HTTP 401）");
        server.abort();
    }
}
