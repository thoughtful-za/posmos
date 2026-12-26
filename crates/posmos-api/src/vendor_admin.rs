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
    if name.trim().is_empty() || name.trim().len() > 80 {
        Err(AdminError::Invalid("display name is invalid".into()))
    } else {
        Ok(())
    }
}

/// Trim whitespace. Empty or whitespace-only values become `None`.
pub fn normalize_terminal_user(raw: &str) -> Result<Option<String>, AdminError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 80 {
        return Err(AdminError::Invalid("terminal user is invalid".into()));
    }
    Ok(Some(trimmed.to_string()))
}

pub fn format_terminal_show_line(
    terminal_id: &str,
    enabled: bool,
    currency: &str,
    terminal_user: Option<&str>,
) -> String {
    format!(
        "terminal={} enabled={} currency={} terminal_user={}",
        terminal_id,
        enabled,
        currency,
        terminal_user.unwrap_or("(none)")
    )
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaxAgeUpdate {
    pub vendor_id: String,
    pub clear: bool,
    pub hours: Option<u32>,
    /// `None` leaves the stored end-of-day flag unchanged.
    pub until_end_of_day: Option<bool>,
}

pub fn parse_max_age_update(args: &[String]) -> Result<MaxAgeUpdate, AdminError> {
    let vendor_id =
        flag_value(args, "--id").ok_or_else(|| AdminError::Invalid("--id is required".into()))?;
    validate_vendor_id(&vendor_id)?;
    let clear = has_flag(args, "--clear");
    let until_end_of_day = has_flag(args, "--until-end-of-day");
    let exact_hours = has_flag(args, "--exact-hours");
    if until_end_of_day && exact_hours {
        return Err(AdminError::Invalid(
            "choose --until-end-of-day or --exact-hours".into(),
        ));
    }
    if clear {
        if flag_value(args, "--hours").is_some() || until_end_of_day || exact_hours {
            return Err(AdminError::Invalid(
                "--clear cannot be combined with other max-age flags".into(),
            ));
        }
        return Ok(MaxAgeUpdate {
            vendor_id,
            clear: true,
            hours: None,
            until_end_of_day: None,
        });
    }
    let hours = match flag_value(args, "--hours") {
        Some(raw) => {
            let hours: u32 = raw
                .parse()
                .map_err(|_| AdminError::Invalid("max receipt age is invalid".into()))?;
            if hours == 0 || hours > 24 * 30 {
                return Err(AdminError::Invalid("max receipt age is invalid".into()));
            }
            Some(hours)
        }
        None => None,
    };
    let until_end_of_day = if until_end_of_day {
        Some(true)
    } else if exact_hours {
        Some(false)
    } else {
        None
    };
    if hours.is_none() && until_end_of_day.is_none() {
        return Err(AdminError::Invalid("--hours is required".into()));
    }
    Ok(MaxAgeUpdate {
        vendor_id,
        clear: false,
        hours,
        until_end_of_day,
    })
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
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

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn parses_max_age_end_of_day_flags() {
        let set = parse_max_age_update(&args(&[
            "--id",
            "vendor-demo-a",
            "--hours",
            "72",
            "--until-end-of-day",
        ]))
        .unwrap();
        assert_eq!(set.hours, Some(72));
        assert_eq!(set.until_end_of_day, Some(true));
        assert!(!set.clear);

        let exact = parse_max_age_update(&args(&[
            "--id",
            "vendor-demo-a",
            "--hours",
            "72",
            "--exact-hours",
        ]))
        .unwrap();
        assert_eq!(exact.until_end_of_day, Some(false));

        let flag_only =
            parse_max_age_update(&args(&["--id", "vendor-demo-a", "--until-end-of-day"])).unwrap();
        assert_eq!(flag_only.hours, None);
        assert_eq!(flag_only.until_end_of_day, Some(true));

        let clear = parse_max_age_update(&args(&["--id", "vendor-demo-a", "--clear"])).unwrap();
        assert!(clear.clear);

        assert!(parse_max_age_update(&args(&[
            "--id",
            "vendor-demo-a",
            "--until-end-of-day",
            "--exact-hours",
        ]))
        .is_err());
        assert!(parse_max_age_update(&args(&["--id", "vendor-demo-a"])).is_err());
    }

    #[test]
    fn terminal_user_trims_and_treats_empty_as_none() {
        assert_eq!(normalize_terminal_user("").unwrap(), None);
        assert_eq!(normalize_terminal_user("   ").unwrap(), None);
        assert_eq!(
            normalize_terminal_user(" till-demo-1 ").unwrap().as_deref(),
            Some("till-demo-1")
        );
        assert!(normalize_terminal_user(&"x".repeat(81)).is_err());
    }

    #[test]
    fn display_name_trims_and_rejects_blank() {
        assert!(validate_display_name("").is_err());
        assert!(validate_display_name("   ").is_err());
        assert!(validate_display_name(" Demo Vendor A ").is_ok());
        assert!(validate_display_name("vendor-a.example.invalid").is_ok());
    }

    #[test]
    fn terminal_show_line_includes_terminal_user() {
        assert_eq!(
            format_terminal_show_line("TERM-DEMO-001", true, "XXX", Some("till-demo-1")),
            "terminal=TERM-DEMO-001 enabled=true currency=XXX terminal_user=till-demo-1"
        );
        assert_eq!(
            format_terminal_show_line("TERM-DEMO-001", true, "XXX", None),
            "terminal=TERM-DEMO-001 enabled=true currency=XXX terminal_user=(none)"
        );
    }
}
