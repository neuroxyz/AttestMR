//! Personal data flowing where it should not: a field that holds an email,
//! a phone number, a national ID, health data and the like, passed on a line
//! the change adds to a log call, an analytics event, an outgoing HTTP
//! request or a cache. These are leads for the reviewers, who prove a real
//! leak with a test (for example one that captures the log output).

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::cheating::FileVersions;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sink {
    Log,
    Analytics,
    ThirdPartyRequest,
    Cache,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PiiFlow {
    pub file: String,
    pub line: u32,
    /// The personal field, as named in the code.
    pub field: String,
    /// What kind of personal data it is.
    pub category: &'static str,
    pub sink: Sink,
    pub evidence: String,
}

/// (category, identifier pattern). Matched on identifiers, not free text.
const FIELDS: &[(&str, &str)] = &[
    ("contact", r"(?i)\b\w*(e_?mail|phone|mobile|msisdn)\w*\b"),
    (
        "national id",
        r"(?i)\b\w*(ssn|social_?security|national_?id|nid|passport|tax_?id|aadhaar)\w*\b",
    ),
    (
        "date of birth",
        r"(?i)\b\w*(dob|date_?of_?birth|birth_?date|birthday)\w*\b",
    ),
    (
        "address",
        r"(?i)\b\w*(home_?address|street|postal_?code|zip_?code|address_?line)\w*\b",
    ),
    (
        "health",
        r"(?i)\b\w*(diagnos\w*|medical|patient|health|blood_?type|prescription|allerg\w*|icd10)\w*\b",
    ),
    (
        "payment",
        r"(?i)\b\w*(card_?number|credit_?card|cvv|iban|account_?number|routing)\w*\b",
    ),
    (
        "credentials",
        r"(?i)\b\w*(password|passwd|secret_?answer|otp_?code)\w*\b",
    ),
    (
        "location",
        r"(?i)\b\w*(ip_?addr\w*|latitude|longitude|geo_?location)\w*\b",
    ),
];

const SINKS: &[(Sink, &str)] = &[
    (
        Sink::Log,
        r"(?i)\b(log(ger)?|logging|console|slog|zap|logrus|Log|System\.out|System\.err|fmt\.Print\w*|print(ln)?|puts|warn|error_log|Rails\.logger|Timber)\s*(\.|::|\()",
    ),
    (
        Sink::Analytics,
        r"(?i)\b(analytics|segment|mixpanel|amplitude|posthog|gtag|ga|track(Event)?|capture|heap|datadog|sentry\.set_user|Sentry\.setUser)\s*(\.|::|\()",
    ),
    (
        Sink::ThirdPartyRequest,
        r"(?i)\b(requests\.(post|put|get)|httpx\.\w+|fetch|axios(\.\w+)?|http\.(Post|Get|NewRequest)|HttpClient|RestTemplate|Http::(post|get)|curl_setopt|URLSession)\s*(\.|::|\()",
    ),
    (
        Sink::Cache,
        r"(?i)\b(redis|cache|memcache\w*|localStorage|sessionStorage)\s*\.\s*(set|put|setItem|setex|hset)\s*\(",
    ),
];

static COMPILED_FIELDS: LazyLock<Vec<(&'static str, Option<Regex>)>> = LazyLock::new(|| {
    FIELDS
        .iter()
        .map(|(c, r)| (*c, Regex::new(r).ok()))
        .collect()
});
static COMPILED_SINKS: LazyLock<Vec<(Sink, Option<Regex>)>> = LazyLock::new(|| {
    SINKS
        .iter()
        .map(|(s, r)| (*s, Regex::new(r).ok()))
        .collect()
});

/// Masking or hashing on the same line means the value does not leave as is.
static MASKED: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(mask|redact|hash|sha256|anonymi[sz]e|pseudonymi[sz]e|scrub|obfuscate)\w*\s*\(",
    )
    .ok()
});

/// Personal data reaching a sink on a line the change adds.
pub fn flows(files: &[FileVersions]) -> Vec<PiiFlow> {
    let mut out = Vec::new();
    for f in files {
        if crate::cheating::is_test_file(&f.path)
            || attestmr_core::languages::language_for_path(&f.path).is_none()
        {
            continue;
        }
        let Some(head) = &f.head else { continue };
        for (line, text) in crate::cheating::new_lines(f.base.as_deref(), head) {
            let t = text.trim_start();
            if t.starts_with("//")
                || t.starts_with('#')
                || t.starts_with("/*")
                || t.starts_with('*')
            {
                continue;
            }
            let Some((sink, at)) = COMPILED_SINKS.iter().find_map(|(s, re)| {
                re.as_ref()
                    .and_then(|r| r.find(&text))
                    .map(|m| (*s, m.end()))
            }) else {
                continue;
            };
            if MASKED.as_ref().is_some_and(|m| m.is_match(&text)) {
                continue;
            }
            // Only what is passed to the sink: the text after its name.
            let args = &text[at..];
            if let Some((category, field)) = COMPILED_FIELDS.iter().find_map(|(c, re)| {
                re.as_ref()
                    .and_then(|r| r.find(args))
                    .map(|m| (*c, m.as_str().to_owned()))
            }) {
                out.push(PiiFlow {
                    file: f.path.clone(),
                    line,
                    field,
                    category,
                    sink,
                    evidence: text
                        .trim()
                        .chars()
                        .take(160)
                        .collect::<String>()
                        .replace('`', "'"),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(path: &str, head: &str) -> Vec<(Sink, &'static str)> {
        flows(&[FileVersions {
            path: path.into(),
            base: None,
            head: Some(head.into()),
        }])
        .into_iter()
        .map(|f| (f.sink, f.category))
        .collect()
    }

    #[test]
    fn personal_data_into_sinks() {
        assert_eq!(
            found(
                "app/signup.py",
                "    logger.info('new user %s', user.email)\n"
            ),
            vec![(Sink::Log, "contact")]
        );
        assert_eq!(
            found(
                "web/track.ts",
                "  analytics.track('checkout', { email: user.email, total })\n"
            ),
            vec![(Sink::Analytics, "contact")]
        );
        assert_eq!(
            found(
                "svc/notify.go",
                "\tresp, err := http.Post(url, \"application/json\", body(patient.Diagnosis))\n"
            ),
            vec![(Sink::ThirdPartyRequest, "health")]
        );
        assert_eq!(
            found(
                "app/Cart.php",
                "        Log::info('card', ['n' => $order->card_number]);\n"
            ),
            vec![(Sink::Log, "payment")]
        );
    }

    #[test]
    fn masked_values_tests_and_other_lines_are_fine() {
        assert!(found(
            "app/signup.py",
            "    logger.info('new user %s', mask_email(user.email))\n"
        )
        .is_empty());
        assert!(found("tests/test_signup.py", "    logger.info(user.email)\n").is_empty());
        assert!(
            found("app/signup.py", "    send_welcome(user.email)\n").is_empty(),
            "not a sink"
        );
        assert!(found(
            "app/signup.py",
            "    logger.info('signup done for %s', user.id)\n"
        )
        .is_empty());
    }
}
