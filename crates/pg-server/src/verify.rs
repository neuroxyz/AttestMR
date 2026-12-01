//! Webhook authenticity. Both checks compare in constant time so response
//! timing does not leak the secret.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

/// GitHub: `X-Hub-Signature-256: sha256=<hex HMAC-SHA256 of the raw body>`.
pub fn github_signature(secret: &[u8], body: &[u8], header: Option<&str>) -> bool {
    let Some(hex_sig) = header.and_then(|h| h.strip_prefix("sha256=")) else {
        return false;
    };
    let Ok(given) = hex::decode(hex_sig) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&given).is_ok()
}

/// GitLab sends the configured secret token as-is in `X-Gitlab-Token`.
pub fn gitlab_token(secret: &[u8], header: Option<&str>) -> bool {
    match header {
        Some(h) => h.len() == secret.len() && bool::from(h.as_bytes().ct_eq(secret)),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_documented_test_vector() {
        // From GitHub's "Validating webhook deliveries" page.
        let sig = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        assert!(github_signature(
            b"It's a Secret to Everybody",
            b"Hello, World!",
            Some(sig)
        ));
        assert!(!github_signature(
            b"It's a Secret to Everybody",
            b"Hello, World?",
            Some(sig)
        ));
        assert!(!github_signature(b"wrong", b"Hello, World!", Some(sig)));
        assert!(!github_signature(
            b"It's a Secret to Everybody",
            b"Hello, World!",
            None
        ));
        assert!(!github_signature(
            b"It's a Secret to Everybody",
            b"Hello, World!",
            Some("sha1=00")
        ));
    }

    #[test]
    fn gitlab_token_must_match_exactly() {
        assert!(gitlab_token(b"s3cret", Some("s3cret")));
        assert!(!gitlab_token(b"s3cret", Some("s3cret ")));
        assert!(!gitlab_token(b"s3cret", None));
    }
}
