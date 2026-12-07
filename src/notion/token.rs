//! The Notion integration token lives in the macOS Keychain, never in the
//! repo or the database. `STINT_NOTION_TOKEN` overrides it (handy for testing).

use anyhow::{Context, Result, bail};

const SERVICE: &str = "com.stint.Stint";
const ACCOUNT: &str = "notion-integration-token";
const MAX_LEN: usize = 256;

fn keychain() -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, ACCOUNT).context("opening the Keychain")
}

/// The saved token, if any. Keychain errors read as "not connected".
pub fn load() -> Option<String> {
    if let Ok(t) = std::env::var("STINT_NOTION_TOKEN") {
        return validate(&t).ok();
    }
    keychain().ok()?.get_password().ok()
}

pub fn save(token: &str) -> Result<()> {
    keychain()?
        .set_password(token)
        .context("saving the token to the Keychain")
}

pub fn clear() -> Result<()> {
    match keychain()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e).context("removing the token from the Keychain"),
    }
}

/// Trims a pasted token and checks it looks like a Notion integration secret.
pub fn validate(raw: &str) -> Result<String> {
    let token = raw.trim();
    if token.is_empty() {
        bail!("Paste your Notion integration secret.");
    }
    if !(token.starts_with("ntn_") || token.starts_with("secret_")) {
        bail!("That doesn't look like a Notion secret (it starts with \"ntn_\" or \"secret_\").");
    }
    if token.len() > MAX_LEN || !token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("The secret has unexpected characters. Copy it again from Notion.");
    }
    Ok(token.to_owned())
}

#[cfg(test)]
mod tests {
    use super::validate;

    #[test]
    fn validates_token_shape() {
        assert_eq!(validate("  ntn_abc123 \n").unwrap(), "ntn_abc123");
        assert!(validate("secret_XYZ").is_ok());
        assert!(validate("").is_err());
        assert!(validate("hello").is_err());
        assert!(validate("ntn_abc def").is_err());
        assert!(validate("ntn_abc\r\nX-Evil: 1").is_err());
    }
}
