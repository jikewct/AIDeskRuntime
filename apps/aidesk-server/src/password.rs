use anyhow::{Context, Result};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};

pub(crate) fn normalize_username(username: &str) -> Result<String, &'static str> {
    let username = username.trim().to_ascii_lowercase();
    if !(3..=32).contains(&username.len())
        || !username
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    {
        return Err(
            "Username must contain 3-32 ASCII letters, digits, underscores, dots or hyphens",
        );
    }
    Ok(username)
}

pub(crate) fn validate_password(password: &str) -> Result<(), &'static str> {
    if !(12..=128).contains(&password.chars().count()) || password.len() > 512 {
        return Err("Password must contain 12-128 characters and at most 512 bytes");
    }
    Ok(())
}

pub(crate) fn hash(password: &str) -> Result<String> {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).context("generate password salt")?;
    let salt =
        SaltString::encode_b64(&salt).map_err(|_| anyhow::anyhow!("encode password salt"))?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| anyhow::anyhow!("hash password"))
}

pub(crate) fn verify(password: &str, hash: &str) -> Result<bool> {
    let parsed =
        PasswordHash::new(hash).map_err(|_| anyhow::anyhow!("invalid stored password hash"))?;
    match Argon2::default().verify_password(password.as_bytes(), &parsed) {
        Ok(()) => Ok(true),
        Err(argon2::password_hash::Error::Password) => Ok(false),
        Err(_) => anyhow::bail!("password verification failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_validation_has_defined_boundaries() {
        assert_eq!(normalize_username(" Alice_01 ").unwrap(), "alice_01");
        for value in ["ab", "a b", "用户", &"a".repeat(33)] {
            assert!(normalize_username(value).is_err());
        }
        assert!(validate_password(&"a".repeat(12)).is_ok());
        assert!(validate_password(&"a".repeat(128)).is_ok());
        assert!(validate_password(&"a".repeat(11)).is_err());
        assert!(validate_password(&"a".repeat(129)).is_err());
    }

    #[test]
    fn argon2id_hashes_are_salted_and_verify_exact_passwords() -> Result<()> {
        let password = "a test password with spaces ";
        let first = hash(password)?;
        let second = hash(password)?;
        assert!(first.starts_with("$argon2id$"));
        assert_ne!(first, second);
        assert!(verify(password, &first)?);
        assert!(!verify(password.trim(), &first)?);
        assert!(!verify("another password", &first)?);
        assert!(verify(password, "malformed").is_err());
        Ok(())
    }
}
