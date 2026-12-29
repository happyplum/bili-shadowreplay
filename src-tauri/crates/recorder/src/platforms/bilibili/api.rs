use super::profile;
use super::response;
use super::response::GeneralResponse;
use super::response::PostVideoMetaResponse;
use super::response::PreuploadResponse;
use super::response::VideoSubmitData;
use crate::account::Account;
use crate::errors::RecorderError;
use crate::utils::user_agent_generator;
use crate::UserInfo as RecorderUserInfo;
use async_trait::async_trait;
use pct_str::PctString;
use pct_str::URIReserved;
use regex::Regex;
use reqwest::{header, redirect, Client, Url};
use serde::Deserialize;
use serde::Serialize;
use serde_json::json;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use std::time::SystemTime;
use tokio::fs::File;
use tokio::io::AsyncReadExt;
use tokio::time::Instant;

pub mod creator;

// A test build must never submit a fixture video to the real platform.
#[cfg(feature = "e2e")]
fn bilibili_origin(_production: &str) -> &str {
    use std::sync::LazyLock;

    static ORIGIN: LazyLock<String> = LazyLock::new(|| {
        let port: u16 = std::env::var("BSR_E2E_PORT")
            .expect("missing E2E platform port")
            .parse()
            .expect("invalid E2E platform port");
        format!("http://127.0.0.1:{port}")
    });
    &ORIGIN
}

#[cfg(not(feature = "e2e"))]
fn bilibili_origin(production: &str) -> &str {
    production
}

const QR_LOGIN_MAX_REDIRECTS: usize = 5;

struct UploadParams<'a> {
    preupload_response: &'a PreuploadResponse,
    post_video_meta_response: &'a PostVideoMetaResponse,
    file_size: u64,
}

impl UploadParams<'_> {
    fn chunk_count(&self) -> Result<usize, RecorderError> {
        let size = self.preupload_response.chunk_size as u64;
        if self.file_size == 0 || size == 0 {
            return Err(RecorderError::InvalidValue);
        }
        usize::try_from(self.file_size.div_ceil(size)).map_err(|_| RecorderError::InvalidValue)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UserInfo {
    pub user_id: String,
    pub user_name: String,
    pub user_sign: String,
    pub user_avatar_url: String,
}

/// Saved Bilibili account profiles.
#[async_trait]
pub trait UserInfoCache: Send + Sync {
    async fn get_user_info(&self, user_id: &str) -> Result<Option<RecorderUserInfo>, String>;
    async fn save_user_info(&self, user_info: &RecorderUserInfo) -> Result<(), String>;
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrInfo {
    pub oauth_key: String,
    pub url: String,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrStatus {
    pub code: u8,
    pub cookies: String,
}

fn generate_user_agent_header() -> reqwest::header::HeaderMap {
    user_agent_generator::random_user_agent_headers()
}

fn account_headers(cookies: &str) -> Result<header::HeaderMap, RecorderError> {
    let mut headers = generate_user_agent_header();
    headers.insert(
        header::COOKIE,
        cookies.parse().map_err(|_| RecorderError::InvalidCookies)?,
    );
    Ok(headers)
}

#[cfg(test)]
mod account_header_tests {
    use super::*;

    #[test]
    fn account_headers_preserve_cookies_verbatim() {
        for cookies in ["", " a=1; b=2 "] {
            let headers = account_headers(cookies).unwrap();
            assert_eq!(headers[header::COOKIE], cookies);
            assert!(headers.contains_key(header::USER_AGENT));
        }
        assert!(matches!(
            account_headers("a=1\r\n"),
            Err(RecorderError::InvalidCookies)
        ));
    }
}

pub async fn get_qr(client: &Client) -> Result<QrInfo, RecorderError> {
    let headers = generate_user_agent_header();
    let res: serde_json::Value = client
        .get(format!(
            "{}/x/passport-login/web/qrcode/generate",
            bilibili_origin("https://passport.bilibili.com")
        ))
        .headers(headers)
        .send()
        .await?
        .json()
        .await?;
    Ok(QrInfo {
        oauth_key: res["data"]["qrcode_key"]
            .as_str()
            .ok_or(RecorderError::InvalidValue)?
            .to_string(),
        url: res["data"]["url"]
            .as_str()
            .ok_or(RecorderError::InvalidValue)?
            .to_string(),
    })
}

pub async fn get_qr_status(client: &Client, qrcode_key: &str) -> Result<QrStatus, RecorderError> {
    let headers = generate_user_agent_header();
    let res: serde_json::Value = client
        .get(format!(
            "{}/x/passport-login/web/qrcode/poll?qrcode_key={qrcode_key}",
            bilibili_origin("https://passport.bilibili.com")
        ))
        .headers(headers)
        .send()
        .await?
        .json()
        .await?;
    let code: u8 = res["data"]["code"].as_u64().unwrap_or(400) as u8;
    let mut cookies: String = String::new();
    if code == 0 {
        let login_url = res["data"]["url"]
            .as_str()
            .ok_or(RecorderError::InvalidValue)?;
        cookies = resolve_qr_login(login_url).await?;
    }
    Ok(QrStatus { code, cookies })
}

/// Exchange the ticket URL returned by QR polling for account cookies.
async fn resolve_qr_login(login_url: &str) -> Result<String, RecorderError> {
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")
        .build()?;
    let mut current_url = Url::parse(login_url).map_err(|error| RecorderError::ApiError {
        error: format!("QR login returned an invalid URL: {error}"),
    })?;
    let mut cookie_values = HashMap::new();

    for redirect_count in 0..=QR_LOGIN_MAX_REDIRECTS {
        if current_url.scheme() != "https" {
            return Err(RecorderError::ApiError {
                error: "QR login redirected to a non-HTTPS URL".to_string(),
            });
        }

        let cookie_header = cookie_values
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        let mut request = client
            .get(current_url.clone())
            .header(header::REFERER, "https://passport.bilibili.com/");
        if !cookie_header.is_empty() {
            request = request.header(header::COOKIE, cookie_header);
        }

        let response = request.send().await?;
        for set_cookie in response.headers().get_all(header::SET_COOKIE) {
            let set_cookie = set_cookie.to_str().map_err(|_| RecorderError::ApiError {
                error: "QR login returned an invalid Set-Cookie header".to_string(),
            })?;
            if let Some((name, value)) = parse_set_cookie(set_cookie) {
                cookie_values.insert(name.to_string(), value.to_string());
            }
        }

        if let Some(cookies) = login_cookies_from_map(&cookie_values) {
            return Ok(cookies);
        }

        let location = response.headers().get(header::LOCATION).cloned();
        drop(response);
        let Some(location) = location else {
            return Err(RecorderError::ApiError {
                error: "QR login succeeded but did not return complete account cookies".to_string(),
            });
        };
        if redirect_count == QR_LOGIN_MAX_REDIRECTS {
            return Err(RecorderError::ApiError {
                error: "QR login redirected too many times".to_string(),
            });
        }
        let location = location.to_str().map_err(|_| RecorderError::ApiError {
            error: "QR login returned an invalid redirect URL".to_string(),
        })?;
        current_url = current_url
            .join(location)
            .map_err(|error| RecorderError::ApiError {
                error: format!("QR login returned an invalid redirect URL: {error}"),
            })?;
    }

    Err(RecorderError::ApiError {
        error: "QR login redirected too many times".to_string(),
    })
}

fn parse_set_cookie(header: &str) -> Option<(&str, &str)> {
    let cookie = header.split(';').next()?;
    let (name, value) = cookie.split_once('=')?;
    let name = name.trim();
    if name.is_empty() {
        None
    } else {
        Some((name, value.trim()))
    }
}

fn login_cookies_from_map(values: &HashMap<String, String>) -> Option<String> {
    let dede_user_id = values.get("DedeUserID")?;
    let sessdata = values.get("SESSDATA")?;
    let bili_jct = values.get("bili_jct")?;
    let mut cookies = vec![
        format!("DedeUserID={dede_user_id}"),
        format!("SESSDATA={sessdata}"),
        format!("bili_jct={bili_jct}"),
    ];

    for optional_name in ["DedeUserID__ckMd5", "sid"] {
        if let Some(value) = values.get(optional_name) {
            cookies.push(format!("{optional_name}={value}"));
        }
    }

    Some(cookies.join("; "))
}

#[cfg(test)]
mod qr_login_tests {
    use super::{login_cookies_from_map, parse_set_cookie};
    use std::collections::HashMap;

    #[test]
    fn parses_set_cookie_without_attributes() {
        assert_eq!(
            parse_set_cookie("SESSDATA=value%2Cwith%2Ccommas; Path=/; HttpOnly"),
            Some(("SESSDATA", "value%2Cwith%2Ccommas"))
        );
    }

    #[test]
    fn requires_complete_login_cookies() {
        let mut values = HashMap::from([
            ("DedeUserID".to_string(), "123".to_string()),
            ("SESSDATA".to_string(), "session".to_string()),
        ]);
        assert!(login_cookies_from_map(&values).is_none());

        values.insert("bili_jct".to_string(), "csrf".to_string());
        values.insert("sid".to_string(), "sid-value".to_string());
        assert_eq!(
            login_cookies_from_map(&values).as_deref(),
            Some("DedeUserID=123; SESSDATA=session; bili_jct=csrf; sid=sid-value")
        );
    }
}

pub async fn logout(client: &Client, account: &Account) -> Result<(), RecorderError> {
    let headers = account_headers(&account.cookies)?;
    let url = format!(
        "{}/login/exit/v2",
        bilibili_origin("https://passport.bilibili.com")
    );
    let params = [("csrf", account.csrf.clone())];
    let _ = client
        .post(url)
        .headers(headers)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .form(&params)
        .send()
        .await?;
    Ok(())
}

async fn read_info_json(response: reqwest::Response) -> Result<Value, RecorderError> {
    let status = response.status();
    if status == reqwest::StatusCode::PRECONDITION_FAILED {
        return Err(RecorderError::SecurityControlError);
    }
    if !status.is_success() {
        return Err(RecorderError::InvalidResponseStatus { status });
    }
    Ok(response.json().await?)
}

pub async fn get_user_info(
    client: &Client,
    account: &Account,
    user_id: &str,
) -> Result<UserInfo, RecorderError> {
    let params: Value = json!({
        "mid": user_id.to_string(),
        "platform": "web",
        "web_location": "1550101",
        "token": "",
        "w_webid": "",
    });
    let params = get_sign(client, params).await?;
    let headers = account_headers(&account.cookies)?;
    let resp = client
        .get(format!(
            "{}/x/space/wbi/acc/info?{params}",
            bilibili_origin("https://api.bilibili.com")
        ))
        .headers(headers)
        .send()
        .await?;

    let res = read_info_json(resp).await?;
    parse_user_info_response(&res, user_id)
}

/// Parse a Bilibili `x/space/wbi/acc/info` JSON body into [`UserInfo`].
pub fn parse_user_info_response(
    res: &serde_json::Value,
    user_id: &str,
) -> Result<UserInfo, RecorderError> {
    let code = res["code"]
        .as_u64()
        .ok_or_else(|| RecorderError::InvalidResponseJson { resp: res.clone() })?;
    if code != 0 {
        log::error!("Get user info failed {code}");
        return Err(RecorderError::InvalidResponseJson { resp: res.clone() });
    }
    Ok(UserInfo {
        user_id: user_id.to_string(),
        user_name: res["data"]["name"].as_str().unwrap_or("").to_string(),
        user_sign: res["data"]["sign"].as_str().unwrap_or("").to_string(),
        user_avatar_url: res["data"]["face"].as_str().unwrap_or("").to_string(),
    })
}

/// Get Bilibili user information, using the persistent profile cache first.
pub async fn get_user_info_cached(
    client: &Client,
    account: &Account,
    user_id: &str,
    cache: &dyn UserInfoCache,
) -> Result<RecorderUserInfo, RecorderError> {
    match cache.get_user_info(user_id).await {
        Ok(Some(user_info)) => return Ok(user_info),
        Ok(None) => {}
        Err(error) => {
            // Continue with the account lookup even when the cache is unavailable.
            log::warn!("Failed to read cached Bilibili user info: {error}");
        }
    }

    let user_info = get_user_info(client, account, user_id).await?;
    let user_info = RecorderUserInfo {
        user_id: user_info.user_id,
        user_name: user_info.user_name,
        user_avatar: user_info.user_avatar_url,
    };

    // A cache write failure should not make an otherwise successful profile
    // request fail. The next lookup can fetch the profile again.
    if let Err(error) = cache.save_user_info(&user_info).await {
        log::warn!("Failed to persist Bilibili user info: {error}");
    }

    Ok(user_info)
}

#[cfg(test)]
mod user_info_cache_tests {
    use super::*;

    struct HitCache;

    #[async_trait]
    impl UserInfoCache for HitCache {
        async fn get_user_info(&self, user_id: &str) -> Result<Option<RecorderUserInfo>, String> {
            Ok(Some(RecorderUserInfo {
                user_id: user_id.to_string(),
                user_name: "cached name".to_string(),
                user_avatar: "https://example.com/avatar.jpg".to_string(),
            }))
        }

        async fn save_user_info(&self, _user_info: &RecorderUserInfo) -> Result<(), String> {
            panic!("a cache hit must not be written again");
        }
    }

    #[tokio::test]
    async fn cached_user_info_does_not_require_a_network_request() {
        let info = get_user_info_cached(&Client::new(), &Account::default(), "123", &HitCache)
            .await
            .unwrap();

        assert_eq!(info.user_id, "123");
        assert_eq!(info.user_name, "cached name");
        assert_eq!(info.user_avatar, "https://example.com/avatar.jpg");
    }
}

#[cfg(test)]
mod info_response_tests {
    use super::*;
    use reqwest::StatusCode;
    use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

    async fn error_for_non_json_body(status: StatusCode) -> RecorderError {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(status.as_u16()).set_body_string("not JSON"))
            .mount(&server)
            .await;
        let client = Client::builder().no_proxy().build().unwrap();
        let response = client.get(server.uri()).send().await.unwrap();
        read_info_json(response).await.unwrap_err()
    }

    #[tokio::test]
    async fn checks_status_before_decoding_json() {
        assert!(matches!(
            error_for_non_json_body(StatusCode::PRECONDITION_FAILED).await,
            RecorderError::SecurityControlError
        ));
        for expected in [StatusCode::FOUND, StatusCode::SERVICE_UNAVAILABLE] {
            assert!(matches!(
                error_for_non_json_body(expected).await,
                RecorderError::InvalidResponseStatus { status } if status == expected
            ));
        }
    }

    #[tokio::test]
    async fn malformed_json_on_success_preserves_the_decode_error() {
        assert!(matches!(
            error_for_non_json_body(StatusCode::CREATED).await,
            RecorderError::ClientError(error) if error.is_decode()
        ));
    }
}

// Method from js code
pub async fn get_sign(client: &Client, mut parameters: Value) -> Result<String, RecorderError> {
    let table = vec![
        46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19,
        29, 28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4,
        22, 25, 54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
    ];
    let nav_info: Value = client
        .get(format!(
            "{}/x/web-interface/nav",
            bilibili_origin("https://api.bilibili.com")
        ))
        .headers(generate_user_agent_header())
        .send()
        .await?
        .json()
        .await?;
    let invalid_response = || RecorderError::InvalidResponseJson {
        resp: nav_info.clone(),
    };
    let re = Regex::new(r"wbi/(.*).png").expect("wbi regex is a valid literal");
    let img_url = nav_info["data"]["wbi_img"]["img_url"]
        .as_str()
        .ok_or_else(invalid_response)?;
    let img = re
        .captures(img_url)
        .and_then(|captures| captures.get(1))
        .ok_or_else(invalid_response)?
        .as_str();
    let sub_url = nav_info["data"]["wbi_img"]["sub_url"]
        .as_str()
        .ok_or_else(invalid_response)?;
    let sub = re
        .captures(sub_url)
        .and_then(|captures| captures.get(1))
        .ok_or_else(invalid_response)?
        .as_str();
    let raw_string = format!("{img}{sub}");
    let mut encoded = Vec::new();
    for x in table {
        if x < raw_string.len() {
            encoded.push(raw_string.as_bytes()[x]);
        }
    }
    // only keep 32 bytes of encoded
    let encoded = encoded
        .get(0..32)
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .ok_or_else(invalid_response)?;
    // Timestamp in seconds
    let wts = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let parameters = parameters
        .as_object_mut()
        .ok_or_else(|| RecorderError::InvalidValue)?;
    parameters.insert("wts".to_owned(), serde_json::Value::String(wts.to_string()));
    // Get all keys from parameters into vec
    let mut keys = parameters
        .keys()
        .map(std::borrow::ToOwned::to_owned)
        .collect::<Vec<String>>();
    // sort keys
    keys.sort();
    let mut params = String::new();
    for (index, x) in keys.iter().enumerate() {
        params.push_str(x);
        params.push('=');
        // Value filters !'()* characters
        let value = parameters
            .get(x)
            .and_then(|value| value.as_str())
            .ok_or_else(|| RecorderError::InvalidValue)?
            .replace(['!', '\'', '(', ')', '*'], "");
        let value = PctString::encode(value.chars(), URIReserved);
        params.push_str(value.as_str());
        // add & if not last
        if index != keys.len() - 1 {
            params.push('&');
        }
    }
    // md5 params+encoded
    let w_rid = md5::compute(params.to_string() + encoded.as_str());
    let params = params + format!("&w_rid={w_rid:x}").as_str();
    Ok(params)
}

// Upload URLs can contain uploadId or csrf. Never forward URLs, response
// bodies or deserialization errors containing server-supplied values to logs.
async fn upload_json(request: reqwest::RequestBuilder) -> Result<Value, RecorderError> {
    let response = request.send().await.map_err(reqwest::Error::without_url)?;
    if !response.status().is_success() {
        return Err(RecorderError::InvalidResponseStatus {
            status: response.status(),
        });
    }
    response
        .json()
        .await
        .map_err(|_| RecorderError::InvalidResponse)
}

fn check_upos_response(body: &Value, require_ack: bool) -> Result<(), RecorderError> {
    let ok = body.get("OK");
    let code = body.get("code");
    if (require_ack && ok.is_none() && code.is_none())
        || ok.is_some_and(|v| v.as_i64() != Some(1))
        || code.is_some_and(|v| v.as_i64() != Some(0))
    {
        return Err(RecorderError::InvalidResponse);
    }
    Ok(())
}

fn member_origin() -> &'static str {
    bilibili_origin("https://member.bilibili.com")
}

fn upos_url(preupload: &PreuploadResponse) -> String {
    let path = preupload.upos_uri.replace("upos:/", "");
    let origin = format!("https:{}", preupload.endpoint);
    format!(
        "{}/{}",
        bilibili_origin(&origin),
        path.trim_start_matches('/')
    )
}

async fn preupload_video(
    client: &Client,
    account: &Account,
    video_file: &Path,
) -> Result<PreuploadResponse, RecorderError> {
    let headers = account_headers(&account.cookies)?;
    let file_name = video_file
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| RecorderError::InvalidValue)?;
    let response = upload_json(
        client
            .get(format!("{}/preupload", member_origin()))
            .query(&[("name", file_name), ("r", "upos"), ("profile", "ugcfx/bup")])
            .headers(headers),
    )
    .await?;
    check_upos_response(&response, false)?;
    serde_json::from_value(response).map_err(|_| RecorderError::InvalidResponse)
}

async fn post_video_meta(
    client: &Client,
    preupload_response: &PreuploadResponse,
    file_size: u64,
) -> Result<PostVideoMetaResponse, RecorderError> {
    let url = format!(
        "{}?uploads=&output=json&profile=ugcfx/bup&filesize={}&partsize={}&biz_id={}",
        upos_url(preupload_response),
        file_size,
        preupload_response.chunk_size,
        preupload_response.biz_id
    );
    let response = upload_json(
        client
            .post(url)
            .header("X-Upos-Auth", &preupload_response.auth),
    )
    .await?;
    check_upos_response(&response, false)?;
    serde_json::from_value(response).map_err(|_| RecorderError::InvalidResponse)
}

async fn upload_video(
    client: &Client,
    params: &UploadParams<'_>,
    mut file: impl tokio::io::AsyncRead + Unpin,
) -> Result<usize, RecorderError> {
    let file_size = params.file_size;
    let chunk_size = params.preupload_response.chunk_size as u64;
    let total_chunks = params.chunk_count()?;
    let mut buffer = Vec::new();
    let capacity = chunk_size.min(file_size) as usize;
    buffer
        .try_reserve_exact(capacity)
        .map_err(|_| RecorderError::InvalidValue)?;
    buffer.resize(capacity, 0);

    let start = Instant::now();
    let max_retries = 3;
    let timeout = Duration::from_secs(30);

    // Return the planned count only after every advertised byte and part
    // has been acknowledged. A short final part is valid only at that size.
    for chunk in 0..total_chunks {
        let offset = chunk as u64 * chunk_size;
        let read_total = (file_size - offset).min(chunk_size) as usize;
        file.read_exact(&mut buffer[..read_total]).await?;

        let mut retry_count = 0;
        let mut success = false;

        while retry_count < max_retries && !success {
            let url = format!(
                "{}?partNumber={}&uploadId={}&chunk={}&chunks={}&size={}&start={}&end={}&total={}",
                upos_url(params.preupload_response),
                chunk + 1,
                params.post_video_meta_response.upload_id,
                chunk,
                total_chunks,
                read_total,
                offset,
                offset + read_total as u64,
                file_size
            );

            match client
                .put(&url)
                .header("X-Upos-Auth", &params.preupload_response.auth)
                .header("Content-Type", "application/octet-stream")
                .header("Content-Length", read_total.to_string())
                .timeout(timeout)
                .body(buffer[..read_total].to_vec())
                .send()
                .await
            {
                Ok(response) => {
                    if response.status().is_success() {
                        // PUT normally has an empty body; reject explicit
                        // UPOS errors even if returned with a 2xx status.
                        let body = response
                            .bytes()
                            .await
                            .map_err(reqwest::Error::without_url)?;
                        if let Ok(json) = serde_json::from_slice(&body) {
                            check_upos_response(&json, false)?;
                        }
                        success = true;
                    } else {
                        log::error!("Upload failed with status: {}", response.status());
                        retry_count += 1;
                        if retry_count < max_retries {
                            tokio::time::sleep(Duration::from_secs(2u64.pow(retry_count as u32)))
                                .await;
                        }
                    }
                }
                Err(e) => {
                    log::error!("Upload error: {}", e.without_url());
                    retry_count += 1;
                    if retry_count < max_retries {
                        tokio::time::sleep(Duration::from_secs(2u64.pow(retry_count as u32))).await;
                    }
                }
            }
        }

        if !success {
            return Err(RecorderError::UploadError {
                err: format!("Failed to upload chunk {chunk} after {max_retries} retries"),
            });
        }

        log::debug!(
            "[bili]speed: {:.1} KiB/s",
            (offset + read_total as u64) as f64 / start.elapsed().as_secs_f64() / 1024.0
        );
    }
    if file.read(&mut [0]).await? != 0 {
        return Err(RecorderError::UploadError {
            err: "Video grew during upload".into(),
        });
    }
    Ok(total_chunks)
}

async fn end_upload(
    client: &Client,
    params: &UploadParams<'_>,
    chunks: usize,
) -> Result<(), RecorderError> {
    if chunks != params.chunk_count()? {
        return Err(RecorderError::InvalidValue);
    }
    let preupload_response = params.preupload_response;
    let url = format!(
        "{}?output=json&name={}&profile=ugcfx/bup&uploadId={}&biz_id={}",
        upos_url(preupload_response),
        preupload_response.upos_uri,
        params.post_video_meta_response.upload_id,
        preupload_response.biz_id
    );
    let parts: Vec<Value> = (1..=chunks)
        .map(|i| json!({ "partNumber": i, "eTag": "etag" }))
        .collect();
    let body = json!({ "parts": parts });
    let response = upload_json(
        client
            .post(url)
            .header("X-Upos-Auth", &preupload_response.auth)
            .json(&body),
    )
    .await?;
    check_upos_response(&response, true)
}

pub async fn prepare_video(
    client: &Client,
    account: &Account,
    video_file: &Path,
) -> Result<profile::Video, RecorderError> {
    let file = File::open(video_file).await?;
    let file_size = file.metadata().await?.len();
    if file_size == 0 {
        return Err(RecorderError::InvalidValue);
    }
    let preupload = preupload_video(client, account, video_file).await?;
    if preupload.chunk_size == 0 {
        return Err(RecorderError::InvalidValue);
    }
    let metaposted = post_video_meta(client, &preupload, file_size).await?;
    let params = UploadParams {
        preupload_response: &preupload,
        post_video_meta_response: &metaposted,
        file_size,
    };
    let uploaded = upload_video(client, &params, file).await?;
    end_upload(client, &params, uploaded).await?;
    let filename = Path::new(&metaposted.key)
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or_else(|| RecorderError::InvalidValue)?;
    Ok(profile::Video {
        title: filename.to_string(),
        filename: filename.to_string(),
        desc: String::new(),
        cid: preupload.biz_id,
    })
}

#[derive(Debug, PartialEq)]
pub enum SubmitError {
    NotSent,
    Rejected(i64),
    Indeterminate,
}

/// The client must not follow redirects or retry this non-idempotent POST.
pub async fn submit_video(
    client: &Client,
    request: reqwest::Request,
    editing: Option<&profile::Archive>,
) -> Result<VideoSubmitData, SubmitError> {
    let response = client.execute(request).await.map_err(|e| {
        if e.is_connect() || e.is_builder() {
            SubmitError::NotSent
        } else {
            SubmitError::Indeterminate
        }
    })?;
    if !response.status().is_success() {
        return Err(SubmitError::Indeterminate);
    }
    let body: Value = response
        .json()
        .await
        .map_err(|_| SubmitError::Indeterminate)?;
    let code = body["code"].as_i64().ok_or(SubmitError::Indeterminate)?;
    if code != 0 {
        return Err(SubmitError::Rejected(code));
    }
    // A successful edit need not return a new video identity.
    if let Some(archive) = editing {
        let data = &body["data"];
        if (!data.is_null() && !data.is_object())
            || data.get("aid").is_some_and(|id| id != archive.aid)
            || data.get("bvid").is_some_and(|id| id != &archive.bvid)
        {
            return Err(SubmitError::Indeterminate);
        }
        return Ok(VideoSubmitData {
            aid: archive.aid,
            bvid: archive.bvid.clone(),
        });
    }
    let data: VideoSubmitData =
        serde_json::from_value(body["data"].clone()).map_err(|_| SubmitError::Indeterminate)?;
    if !profile::valid_bvid(&data.bvid) {
        return Err(SubmitError::Indeterminate);
    }
    Ok(data)
}

pub async fn upload_cover(
    client: &Client,
    account: &Account,
    cover: &str,
) -> Result<String, RecorderError> {
    let url = format!(
        "{}/x/vu/web/cover/up?ts={}&csrf={}",
        member_origin(),
        chrono::Local::now().timestamp_millis(),
        account.csrf
    );
    let headers = account_headers(&account.cookies)?;
    let params = [("csrf", account.csrf.clone()), ("cover", cover.to_string())];
    let body = upload_json(client.post(url).headers(headers).form(&params)).await?;
    if body["code"].as_i64() != Some(0) {
        return Err(RecorderError::InvalidResponse);
    }
    body["data"]["url"]
        .as_str()
        .filter(|url| !url.is_empty())
        .map(str::to_string)
        .ok_or(RecorderError::InvalidResponse)
}

pub async fn get_video_typelist(
    client: &Client,
    account: &Account,
) -> Result<Vec<response::Typelist>, RecorderError> {
    let url = format!("{}/x/vupre/web/archive/pre?lang=cn", member_origin());
    let headers = account_headers(&account.cookies)?;
    let resp: GeneralResponse = client
        .get(url)
        .headers(headers)
        .send()
        .await?
        .json()
        .await?;
    if resp.code == 0 {
        if let response::Data::VideoTypeList(data) = resp.data {
            Ok(data.typelist)
        } else {
            Err(RecorderError::InvalidResponse)
        }
    } else {
        log::error!("Get video typelist failed with code {}", resp.code);
        Err(RecorderError::InvalidResponse)
    }
}

#[cfg(test)]
mod upload_tests {
    use super::*;
    use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn incomplete_reads_never_send_or_count_a_partial_chunk() {
        let client = Client::new();
        let preupload = PreuploadResponse {
            endpoint: String::new(),
            upos_uri: String::new(),
            auth: String::new(),
            chunk_size: 4,
            biz_id: 1,
        };
        let meta = PostVideoMetaResponse {
            bucket: String::new(),
            key: String::new(),
            upload_id: String::new(),
        };
        let mut params = UploadParams {
            preupload_response: &preupload,
            post_video_meta_response: &meta,
            file_size: 3,
        };
        let broken = tokio_test::io::Builder::new()
            .read(b"a")
            .read_error(std::io::Error::other("disk"))
            .build();
        assert!(matches!(
            upload_video(&client, &params, broken).await,
            Err(RecorderError::IoError(e)) if e.to_string() == "disk"
        ));
        assert!(matches!(
            upload_video(&client, &params, &b"ab"[..]).await,
            Err(RecorderError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof
        ));
        params.file_size = 5;
        assert_eq!(params.chunk_count().unwrap(), 2);
        for chunks in [0, 1, 3] {
            assert!(matches!(
                end_upload(&client, &params, chunks).await,
                Err(RecorderError::InvalidValue)
            ));
        }
    }

    #[test]
    fn finalization_requires_explicit_consistent_success() {
        for body in [
            json!({}),
            json!({"OK":0}),
            json!({"code":-1}),
            json!({"OK":1,"code":1}),
        ] {
            assert!(check_upos_response(&body, true).is_err());
        }
        assert!(check_upos_response(&json!({"OK":1}), true).is_ok());
        assert!(check_upos_response(&json!({"code":0}), true).is_ok());
    }

    #[tokio::test]
    async fn http_errors_do_not_expose_upload_urls_or_bodies() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503).set_body_json(json!({"OK":1,"auth":"secret"})))
            .mount(&server)
            .await;
        let error = upload_json(Client::new().post(format!("{}/?uploadId=secret", server.uri())))
            .await
            .unwrap_err();
        assert!(!format!("{error:?}").contains("secret"));
        assert!(matches!(error, RecorderError::InvalidResponseStatus { .. }));
    }

    #[tokio::test]
    async fn lost_response_is_indeterminate_and_not_retried() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(5)))
            .expect(1)
            .mount(&server)
            .await;
        let client = Client::builder()
            .retry(reqwest::retry::never())
            .build()
            .unwrap();
        let request = client
            .post(server.uri())
            .timeout(Duration::from_millis(500))
            .build()
            .unwrap();
        assert_eq!(
            submit_video(&client, request, None).await.unwrap_err(),
            SubmitError::Indeterminate
        );
    }

    #[tokio::test]
    async fn only_explicit_business_rejection_allows_resubmission_after_sending() {
        let client = Client::new();
        let accepted = json!({"code":0,"data":{"aid":1,"bvid":"BV123"}});
        for (status, body, expected) in [
            (200, accepted.clone(), Ok("BV123".to_string())),
            (
                200,
                json!({"code":-400,"data":accepted["data"]}),
                Err(SubmitError::Rejected(-400)),
            ),
            (503, accepted, Err(SubmitError::Indeterminate)),
            (
                200,
                json!({"code":0,"data":{"aid":1,"bvid":""}}),
                Err(SubmitError::Indeterminate),
            ),
            (200, json!({}), Err(SubmitError::Indeterminate)),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
            let request = client.post(server.uri()).build().unwrap();
            assert_eq!(
                submit_video(&client, request, None)
                    .await
                    .map(|data| data.bvid),
                expected
            );
        }
    }
}
