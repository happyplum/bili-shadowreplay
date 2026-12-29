//! Single-request text and vision calls for upload covers.

use crate::config::{LlmConfig, LlmConnection, LlmProvider};
use rig_core::{
    agent::AgentBuilder,
    client::{CompletionClient, Nothing},
    completion::{CompletionModel, Message, Prompt},
    message::{ImageMediaType, UserContent},
    providers::{ollama, openai, openrouter},
    OneOrMany,
};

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

fn image_media_type(mime_type: &str) -> Result<ImageMediaType, String> {
    match mime_type.trim().to_ascii_lowercase().as_str() {
        "image/png" => Ok(ImageMediaType::PNG),
        "image/jpg" | "image/jpeg" => Ok(ImageMediaType::JPEG),
        "image/gif" => Ok(ImageMediaType::GIF),
        "image/webp" => Ok(ImageMediaType::WEBP),
        mime => Err(format!(
            "Unsupported image media type: {mime}. Use PNG, JPEG, GIF, or WebP."
        )),
    }
}

async fn complete(
    connection: LlmConnection<'_>,
    model: &str,
    preamble: &str,
    prompt: &str,
    images: &[LlmImage],
) -> Result<String, String> {
    let mut contents = Vec::with_capacity(1 + images.len());
    contents.push(UserContent::text(prompt.to_string()));
    for image in images {
        let data = image
            .data
            .split_once("base64,")
            .map_or(image.data.as_str(), |(_, payload)| payload)
            .trim();
        if !data.is_empty() {
            let media_type = image_media_type(&image.mime_type)?;
            contents.push(UserContent::image_base64(
                data.to_string(),
                Some(media_type),
                None,
            ));
        }
    }
    let message = Message::User {
        content: OneOrMany::many(contents).map_err(|e| e.to_string())?,
    };
    let LlmConnection {
        provider,
        endpoint,
        api_key,
    } = connection;
    match provider {
        LlmProvider::Ollama => {
            let client = ollama::Client::builder()
                .api_key(Nothing)
                .base_url(endpoint)
                .build()
                .map_err(|e| e.to_string())?;
            prompt_model(client.completion_model(model), preamble, message).await
        }
        LlmProvider::OpenRouter => {
            let client = openrouter::Client::builder()
                .api_key(api_key)
                .base_url(endpoint)
                .build()
                .map_err(|e| e.to_string())?;
            prompt_model(client.completion_model(model), preamble, message).await
        }
        _ => {
            let client = openai::CompletionsClient::builder()
                .api_key(api_key)
                .base_url(endpoint)
                .build()
                .map_err(|e| e.to_string())?;
            prompt_model(client.completion_model(model), preamble, message).await
        }
    }
}

async fn prompt_model<M: CompletionModel + 'static>(
    model: M,
    preamble: &str,
    message: Message,
) -> Result<String, String> {
    let client = AgentBuilder::new(model).preamble(preamble).build();
    client
        .prompt(message)
        .max_turns(1)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::HeaderMap, routing::post, Json, Router};
    use serde_json::{json, Value};

    #[test]
    fn cover_image_types() {
        for (mime, expected) in [
            ("image/png", ImageMediaType::PNG),
            (" IMAGE/JPG ", ImageMediaType::JPEG),
            ("image/jpeg", ImageMediaType::JPEG),
            ("image/gif", ImageMediaType::GIF),
            ("image/webp", ImageMediaType::WEBP),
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
                let user = &body["messages"][1];
                assert_eq!(user["role"], "user");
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
}
