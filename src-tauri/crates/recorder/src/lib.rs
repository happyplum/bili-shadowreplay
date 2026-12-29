//! Bilibili account and submission APIs for the desktop editor.

pub mod account;
pub mod errors;
pub mod platforms;
mod utils;

#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, Default)]
pub struct UserInfo {
    pub user_id: String,
    pub user_name: String,
    pub user_avatar: String,
}
