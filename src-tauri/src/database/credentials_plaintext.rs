use std::io;

pub struct CredentialCipher;

impl CredentialCipher {
    pub const ENCRYPTED: bool = false;

    pub fn new(_key: &[u8]) -> io::Result<Self> {
        Ok(Self)
    }

    pub async fn load(pool: &sqlx::SqlitePool) -> io::Result<Self> {
        super::check_credential_mode(pool).await?;
        Self::new(&[])
    }

    pub fn encrypt(&self, value: &str) -> io::Result<String> {
        Ok(value.to_owned())
    }

    pub fn decrypt(&self, value: &str) -> io::Result<String> {
        Ok(value.to_owned())
    }
}
