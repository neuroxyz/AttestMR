//! Static checks on hidden tests: no network, no long sleeps, no unseeded
//! randomness, no reading files outside fixtures. Flaky or environment-
//! dependent tests would make the exam unfair to the coder.

use std::sync::LazyLock;

use regex::Regex;

use super::model::TestLanguage;

struct Rule {
    re: Regex,
    message: &'static str,
}

fn rules(raw: &[(&str, &'static str)]) -> Vec<Rule> {
    raw.iter()
        .filter_map(|(re, message)| Regex::new(re).ok().map(|re| Rule { re, message }))
        .collect()
}

static PYTHON: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    rules(&[
        (
            r"(?m)^\s*(import|from)\s+(requests|httpx|urllib|socket|aiohttp|http\.client)\b",
            "uses the network directly; use the `api` fixture",
        ),
        (r"time\.sleep\(\s*(\d+(\.\d+)?)\s*\)", "SLEEP"),
        (
            r"\brandom\.(random|randint|choice|shuffle|sample|uniform|randrange)\(",
            "RANDOM",
        ),
        (r"\buuid\.uuid[14]\(", "uses random UUIDs; use fixed values"),
        (
            r#"\bopen\(\s*["'](?:/|\.\./|~)"#,
            "reads files outside fixtures",
        ),
        (
            r"(?m)^\s*@pytest\.mark\.(skip|xfail)",
            "is skipped or expected to fail",
        ),
    ])
});

static TYPESCRIPT: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    rules(&[
        (
            r#"\bfrom\s+["'](node:)?(http|https|net|dgram|axios|node-fetch|undici)["']"#,
            "uses the network directly; use `api` from the harness",
        ),
        (
            r"\bfetch\(",
            "uses the network directly; use `api` from the harness",
        ),
        (r"setTimeout\([^,]+,\s*(\d+)\s*\)", "SLEEP_MS"),
        (r"\bMath\.random\(", "uses unseeded randomness"),
        (
            r"\bcrypto\.randomUUID\(",
            "uses random UUIDs; use fixed values",
        ),
        (
            r#"readFileSync\(\s*["'](?:/|\.\./|~)"#,
            "reads files outside fixtures",
        ),
        (
            r"\b(it|test|describe)\.(skip|todo|only)\b",
            "is skipped or focused",
        ),
    ])
});

/// JUnit, Kotest, `go test`, xUnit/NUnit/MSTest, PHPUnit, RSpec/Minitest,
/// package:test, XCTest and Rust tests.
static NATIVE: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    rules(&[
        (
            r"(?m)^\s*(@Disabled|@Ignore|@org\.junit\S*\.(Disabled|Ignore))\b|\[(Ignore|Skip)\b|\(Skip\s*=|#\[ignore\]|\bt\.Skip(Now|f)?\(|markTestSkipped|\b(xit|xdescribe|skip)\s*[\(:]|XCTSkip",
            "is skipped",
        ),
        (r"Thread\.sleep\(\s*(\d+)L?\s*\)", "SLEEP_MS"),
        (r"time\.Sleep\(\s*(\d+)\s*\*\s*time\.Second", "SLEEP"),
        (
            r#"https?://(?:[a-z0-9-]+\.)+(?:com|org|net|io|dev)\b"#,
            "reaches the internet",
        ),
    ])
});

/// Problems found in `code`; empty when the test is acceptable.
pub fn lint(language: TestLanguage, code: &str) -> Vec<String> {
    let rules = match language {
        TestLanguage::Python => &*PYTHON,
        TestLanguage::TypeScript => &*TYPESCRIPT,
        TestLanguage::Native => &*NATIVE,
    };
    let seeded = code.contains("random.seed(");
    let mut out = Vec::new();
    for rule in rules {
        for cap in rule.re.captures_iter(code) {
            let message = match rule.message {
                "SLEEP" => match cap.get(1).and_then(|m| m.as_str().parse::<f64>().ok()) {
                    Some(s) if s > 1.0 => format!("sleeps {s} s (limit 1 s)"),
                    _ => continue,
                },
                "SLEEP_MS" => match cap.get(1).and_then(|m| m.as_str().parse::<u64>().ok()) {
                    Some(ms) if ms > 1000 => format!("sleeps {ms} ms (limit 1000 ms)"),
                    _ => continue,
                },
                "RANDOM" if seeded => continue,
                "RANDOM" => "uses randomness without random.seed()".to_owned(),
                m => m.to_owned(),
            };
            if !out.contains(&message) {
                out.push(message);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_rules() {
        assert!(lint(
            TestLanguage::Python,
            "def test_x(api):\n    assert api.get('/x')[0] == 200\n"
        )
        .is_empty());
        assert!(lint(TestLanguage::Python, "import requests\n")[0].contains("network"));
        assert!(lint(TestLanguage::Python, "time.sleep(0.5)").is_empty());
        assert!(lint(TestLanguage::Python, "time.sleep(2)")[0].contains("sleeps 2"));
        assert!(lint(TestLanguage::Python, "random.randint(1, 3)")[0].contains("random.seed"));
        assert!(lint(TestLanguage::Python, "random.seed(1)\nrandom.randint(1, 3)").is_empty());
        assert!(!lint(TestLanguage::Python, "open('/etc/passwd')").is_empty());
        assert!(lint(TestLanguage::Python, "open('fixtures/a.csv')").is_empty());
    }

    #[test]
    fn typescript_rules() {
        assert!(lint(
            TestLanguage::TypeScript,
            "const r = await api('GET', '/x');"
        )
        .is_empty());
        assert!(!lint(TestLanguage::TypeScript, "await fetch('http://x')").is_empty());
        assert!(!lint(TestLanguage::TypeScript, "setTimeout(done, 5000)").is_empty());
        assert!(!lint(TestLanguage::TypeScript, "Math.random()").is_empty());
        assert!(!lint(TestLanguage::TypeScript, "it.skip('x', () => {})").is_empty());
    }
}
