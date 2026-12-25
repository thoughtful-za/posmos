use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::models::PaymentStatus;
use crate::sanitize::looks_like_terminal_id;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminError {
    Invalid(String),
    Conflict(String),
}

pub fn validate_vendor_id(id: &str) -> Result<(), AdminError> {
    if (3..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        Ok(())
    } else {
        Err(AdminError::Invalid("vendor id is invalid".into()))
    }
}

pub fn validate_display_name(name: &str) -> Result<(), AdminError> {
    if name.trim().is_empty() || name.len() > 80 {
        Err(AdminError::Invalid("display name is invalid".into()))
    } else {
        Ok(())
    }
}

pub fn validate_terminal_id(id: &str) -> Result<(), AdminError> {
    if looks_like_terminal_id(id) {
        Ok(())
    } else {
        Err(AdminError::Invalid("terminal id is invalid".into()))
    }
}

pub fn validate_callback_url(url: &str) -> Result<(), AdminError> {
    if url.starts_with("https://") && !url.contains('@') && url.len() < 2048 {
        Ok(())
    } else {
        Err(AdminError::Invalid("callback URL must be HTTPS".into()))
    }
}

pub fn validate_secrets_differ(api_hmac: &str, callback_secret: &str) -> Result<(), AdminError> {
    if api_hmac == callback_secret {
        Err(AdminError::Invalid(
            "API HMAC secret and callback secret must differ".into(),
        ))
    } else {
        Ok(())
    }
}

pub fn parse_statuses(raw: Option<&str>) -> Result<Vec<PaymentStatus>, AdminError> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for part in raw.split(',') {
        match PaymentStatus::parse(part.trim()) {
            Some(status) => out.push(status),
            None => return Err(AdminError::Invalid("status list is invalid".into())),
        }
    }
    Ok(out)
}

pub fn refuse_takeover(
    current_owner: Option<&str>,
    target_vendor: &str,
    force: bool,
) -> Result<(), AdminError> {
    match current_owner {
        Some(owner) if owner != target_vendor && !force => Err(AdminError::Conflict(
            "terminal belongs to another vendor".into(),
        )),
        _ => Ok(()),
    }
}

pub fn active_key_count(enabled_flags: &[bool]) -> usize {
    enabled_flags.iter().filter(|flag| **flag).count()
}

pub fn can_enable_another_key(enabled_flags: &[bool]) -> Result<(), AdminError> {
    if active_key_count(enabled_flags) >= 2 {
        Err(AdminError::Invalid(
            "a vendor may have at most two active keys".into(),
        ))
    } else {
        Ok(())
    }
}

pub fn generate_secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

pub fn write_secret_file(path: &Path, contents: &str) -> Result<(), AdminError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| AdminError::Invalid("could not write secret file".into()))?;
    file.write_all(contents.as_bytes())
        .map_err(|_| AdminError::Invalid("could not write secret file".into()))?;
    Ok(())
}

pub fn hidden_secret(present: bool) -> &'static str {
    if present {
        "(set)"
    } else {
        "(none)"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn rejects_bad_vendor_and_http_callback() {
        assert!(validate_vendor_id("Vendor A").is_err());
        assert!(validate_vendor_id("vendor-demo-a").is_ok());
        assert!(validate_callback_url("http://callbacks.example.invalid/posmos").is_err());
        assert!(validate_callback_url("https://callbacks.example.invalid/posmos").is_ok());
    }

    #[test]
    fn refuses_takeover_unless_forced() {
        assert!(refuse_takeover(Some("vendor-demo-b"), "vendor-demo-a", false).is_err());
        assert!(refuse_takeover(Some("vendor-demo-b"), "vendor-demo-a", true).is_ok());
    }

    #[test]
    fn secrets_must_differ_and_file_is_owner_only() {
        assert!(validate_secrets_differ("same", "same").is_err());
        let dir = std::env::temp_dir().join("posmos-vendor-secret-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("secret.txt");
        write_secret_file(&path, "demo-secret-not-for-prod").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn at_most_two_active_keys() {
        assert!(can_enable_another_key(&[true, true]).is_err());
        assert!(can_enable_another_key(&[true, false]).is_ok());
    }
}
