pub mod account;
pub mod config;
pub mod cover_ai;
pub mod cover_fonts;
pub mod macros;
pub mod migrate;
pub mod project;
pub mod screenshot;
pub mod sticker;
pub mod task;
pub mod upload;
pub mod utils;
pub mod video;
pub mod video_editing;

use crate::database::account::AccountRow;

#[derive(serde::Serialize)]
pub struct AccountInfo {
    pub accounts: Vec<AccountRow>,
}
