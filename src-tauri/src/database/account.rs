use recorder::account::Account;

use super::credentials::CredentialCipher;
use super::Database;
use super::DatabaseError;

#[derive(Debug, Clone, Default, serde::Serialize, sqlx::FromRow)]
pub struct AccountRow {
    pub platform: String,
    pub uid: String,
    pub name: String,
    pub avatar: String,
    #[serde(skip_serializing)]
    pub csrf: String,
    #[serde(skip_serializing)]
    pub cookies: String,
    pub created_at: String,
}

impl AccountRow {
    pub fn to_account(&self) -> Account {
        Account {
            platform: self.platform.clone(),
            id: self.uid.clone(),
            name: self.name.clone(),
            avatar: self.avatar.clone(),
            csrf: self.csrf.clone(),
            cookies: self.cookies.clone(),
        }
    }
}

impl Database {
    fn decrypt_account(&self, mut account: AccountRow) -> Result<AccountRow, DatabaseError> {
        account.csrf = self.credentials.decrypt(&account.csrf)?;
        account.cookies = self.credentials.decrypt(&account.cookies)?;
        Ok(account)
    }

    pub async fn add_account(&self, account: &AccountRow) -> Result<(), DatabaseError> {
        sqlx::query(
            "INSERT INTO accounts (uid, platform, name, avatar, csrf, cookies, created_at, credentials_encrypted)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(&account.uid)
        .bind(&account.platform)
        .bind(&account.name)
        .bind(&account.avatar)
        .bind(self.credentials.encrypt(&account.csrf)?)
        .bind(self.credentials.encrypt(&account.cookies)?)
        .bind(&account.created_at)
        .bind(CredentialCipher::ENCRYPTED)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn remove_account(&self, platform: &str, uid: &str) -> Result<(), DatabaseError> {
        let sql = sqlx::query("DELETE FROM accounts WHERE uid = $1 and platform = $2")
            .bind(uid)
            .bind(platform)
            .execute(&self.pool)
            .await?;
        if sql.rows_affected() != 1 {
            return Err(DatabaseError::NotFound);
        }
        Ok(())
    }

    pub async fn get_accounts(&self) -> Result<Vec<AccountRow>, DatabaseError> {
        sqlx::query_as::<_, AccountRow>("SELECT * FROM accounts WHERE platform = 'bilibili'")
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|account| self.decrypt_account(account))
            .collect()
    }

    pub async fn get_account(
        &self,
        platform: &str,
        uid: &str,
    ) -> Result<AccountRow, DatabaseError> {
        let account = sqlx::query_as::<_, AccountRow>(
            "SELECT * FROM accounts WHERE uid = $1 and platform = $2",
        )
        .bind(uid)
        .bind(platform)
        .fetch_one(&self.pool)
        .await?;
        self.decrypt_account(account)
    }

    /// The category list can be requested before the user picks a posting account.
    pub async fn get_account_by_platform(
        &self,
        platform: &str,
    ) -> Result<AccountRow, DatabaseError> {
        let account = sqlx::query_as::<_, AccountRow>(
            "SELECT * FROM accounts WHERE platform = ? ORDER BY random() LIMIT 1",
        )
        .bind(platform)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DatabaseError::NotFound)?;
        self.decrypt_account(account)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stores_accounts_in_the_selected_mode() {
        let pool = crate::database::memory_pool().await;
        let db = Database::new(
            pool.clone(),
            CredentialCipher::new(&[0; 32]).unwrap(),
            crate::events::EventBus::new(),
        );
        db.add_account(&AccountRow {
            uid: "123".into(),
            platform: "bilibili".into(),
            name: "test".into(),
            csrf: "test-csrf".into(),
            cookies: "test-cookies".into(),
            ..Default::default()
        })
        .await
        .unwrap();
        crate::database::check_credential_mode(&pool).await.unwrap();
        let stored: (String, String, i64) =
            sqlx::query_as("SELECT csrf, cookies, credentials_encrypted FROM accounts")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(stored.0 != "test-csrf", CredentialCipher::ENCRYPTED);
        assert_eq!(stored.1 != "test-cookies", CredentialCipher::ENCRYPTED);
        assert_eq!(stored.2, i64::from(CredentialCipher::ENCRYPTED));
        let first = db.get_account("bilibili", "123").await.unwrap();
        assert_eq!(first.csrf, "test-csrf");
        assert_eq!(first.cookies, "test-cookies");
        let account = db.get_account_by_platform("bilibili").await.unwrap();
        assert_eq!(account.uid, first.uid);
        assert_eq!(account.cookies, first.cookies);
        assert_eq!(account.csrf, first.csrf);
        db.add_account(&AccountRow {
            uid: "456".into(),
            csrf: String::new(),
            ..account
        })
        .await
        .unwrap();
        assert!(db
            .get_account("bilibili", "456")
            .await
            .unwrap()
            .csrf
            .is_empty());
        let accounts = db.get_accounts().await.unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(accounts.iter().all(|row| row.platform == "bilibili"));
        assert!(accounts
            .iter()
            .all(|account| account.cookies == "test-cookies"));
        let public = serde_json::to_value(&accounts).unwrap();
        for row in public.as_array().unwrap() {
            assert!(row.get("uid").is_some());
            assert!(row.get("csrf").is_none());
            assert!(row.get("cookies").is_none());
        }
        let rows: Vec<(String, String, i64)> =
            sqlx::query_as("SELECT csrf, cookies, credentials_encrypted FROM accounts")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert!(rows.iter().all(|(csrf, cookies, encrypted)| {
            *encrypted == i64::from(CredentialCipher::ENCRYPTED)
                && if CredentialCipher::ENCRYPTED {
                    !csrf.is_empty() && cookies != "test-cookies"
                } else {
                    (csrf.is_empty() || csrf == "test-csrf") && cookies == "test-cookies"
                }
        }));
        db.remove_account("bilibili", "456").await.unwrap();
        assert!(db.get_account("bilibili", "123").await.is_ok());
        assert_eq!(db.get_accounts().await.unwrap().len(), 1);
        sqlx::query("UPDATE accounts SET credentials_encrypted = ?")
            .bind(!CredentialCipher::ENCRYPTED)
            .execute(&pool)
            .await
            .unwrap();
        let error = crate::database::check_credential_mode(&pool)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        let unchanged: (String, String) = sqlx::query_as("SELECT csrf, cookies FROM accounts")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(unchanged, (stored.0, stored.1));
    }
}
