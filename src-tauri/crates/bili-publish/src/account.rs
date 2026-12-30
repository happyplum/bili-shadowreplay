/// Credentials for a single Bilibili account.
#[derive(Debug, Clone, Default)]
pub struct Account {
    pub id: String,
    pub csrf: String,
    pub cookies: String,
}
