use regex::Regex;
use std::{ops::Range, sync::LazyLock};

pub const MASK: &str = "[REDACTED_SECRET]";

static KNOWN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)-----BEGIN [^\r\n-]*PRIVATE KEY-----.*?(?:-----END [^\r\n-]*PRIVATE KEY-----|\z)|\b(?:sk-[a-z0-9_-]{12,}|gh[pousr]_[a-z0-9]{16,}|github_pat_[a-z0-9_]{20,}|AKIA[A-Z0-9]{16}|xox[a-z]-[a-z0-9-]{10,}|sch_[a-z0-9_-]{32,}|eyJ[a-z0-9_-]+\.[a-z0-9_-]+\.[a-z0-9_-]+)|\b(?:postgres(?:ql)?|mysql|mongodb(?:\+srv)?|redis|mssql)://[^\s]+").unwrap()
});
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?im)(?:^|\s)(?:export[ \t]+)?[a-z_][a-z0-9_.-]*[ \t]*=[ \t]*("[^"\r\n]*"|'[^'\r\n]*'|[^\s#]+)"#).unwrap()
});
static SENSITIVE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)token|secret|password|passwd|credential|api.?key|private.?key|database.?url|dsn",
    )
    .unwrap()
});
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[A-Za-z0-9_+/=-]{32,}\b").unwrap());

fn high_entropy(value: &str) -> bool {
    let mut counts = [0u32; 256];
    for byte in value.bytes() {
        counts[byte as usize] += 1;
    }
    let entropy: f64 = counts
        .into_iter()
        .filter(|&n| n > 0)
        .map(|n| {
            let p = f64::from(n) / value.len() as f64;
            -p * p.log2()
        })
        .sum();
    entropy >= 4.25
        && value.bytes().any(|b| b.is_ascii_digit())
        && value.bytes().any(|b| b.is_ascii_lowercase())
        && value.bytes().any(|b| b.is_ascii_uppercase())
}

pub fn matches(text: &str) -> Vec<Range<usize>> {
    let mut spans: Vec<_> = KNOWN.find_iter(text).map(|m| m.range()).collect();
    for m in ASSIGNMENT.captures_iter(text) {
        let value = m.get(1).unwrap();
        let key = &text[m.get(0).unwrap().start()..value.start()];
        if SENSITIVE_KEY.is_match(key) || high_entropy(value.as_str()) {
            spans.push(value.range());
        }
    }
    spans.extend(
        TOKEN
            .find_iter(text)
            .filter(|m| high_entropy(m.as_str()))
            .map(|m| m.range()),
    );
    spans.sort_by_key(|span| span.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for span in spans {
        if let Some(last) = merged.last_mut().filter(|last| last.end >= span.start) {
            last.end = last.end.max(span.end);
        } else {
            merged.push(span);
        }
    }
    merged
}

pub fn scrub(text: &str) -> (String, usize) {
    let spans = matches(text);
    let mut result = String::with_capacity(text.len());
    let mut position = 0;
    for span in &spans {
        result.push_str(&text[position..span.start]);
        result.push_str(MASK);
        position = span.end;
    }
    result.push_str(&text[position..]);
    (result, spans.len())
}

pub fn stream_prefix(text: &str) -> usize {
    let Some(mut end) = text.rfind('\n').map(|index| index + 1) else {
        return 0;
    };
    let complete = &text[..end];
    static OPEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)-----BEGIN [^\r\n-]*PRIVATE KEY-----").unwrap());
    static CLOSE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)-----END [^\r\n-]*PRIVATE KEY-----").unwrap());
    if let Some(open) = OPEN.find_iter(complete).last()
        && !CLOSE.is_match(&complete[open.end()..])
    {
        end = complete[..open.start()]
            .rfind('\n')
            .map_or(0, |index| index + 1);
    }
    end
}

pub fn blocked(exe: &str, title: &str, url: &str, extra: &[String]) -> bool {
    let exe = exe.to_ascii_lowercase();
    let title = title.to_ascii_lowercase();
    let url = url.to_ascii_lowercase();
    [
        "1password.exe",
        "bitwarden.exe",
        "keepass.exe",
        "keepassxc.exe",
        "credentialuibroker.exe",
        "logonui.exe",
    ]
    .contains(&exe.as_str())
        || [
            ".env",
            "api keys",
            "api-keys",
            "developer settings",
            "developer-settings",
            "credentials",
            "secrets",
            "secret key",
        ]
        .iter()
        .any(|part| title.contains(part) || url.contains(part))
        || extra
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .any(|part| exe.contains(&part) || title.contains(&part) || url.contains(&part))
}

/// Reduces a browser address to scrubbed host and path ("dndbeyond.com/classes/barbarian"),
/// dropping the scheme, credentials, port, query and fragment. Non-web
/// addresses (files, browser pages) give an empty string.
pub fn site(url: &str) -> String {
    let url = url.trim();
    let rest = match url.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") => rest,
        Some(_) => return String::new(),
        None if url.contains(':') && !url.split(['/', '?', '#']).next().unwrap_or("").contains('.') => return String::new(),
        None => url,
    };
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("").to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    if host.is_empty() || host.contains(char::is_whitespace) {
        return String::new();
    }
    let path = path.trim_end_matches('/');
    // The host is scrubbed on its own: a long id in the path reads as one
    // token with the slashes before it, and would take "com" along.
    let path: String = path.chars().take(160usize.saturating_sub(host.chars().count() + 1)).collect();
    let host = scrub(&host.chars().take(160).collect::<String>()).0;
    if path.is_empty() { host } else { format!("{host}/{}", scrub(&path).0) }
}

/// The host part of [`site`].
pub fn host(site: &str) -> &str {
    site.split('/').next().unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_id_in_the_path_leaves_the_host_readable() {
        let id = "DAG1a2B3c4D/x9Y8w7V6u5T4s3R2q1P0oN/edit";
        assert_eq!(site(&format!("https://www.canva.com/design/{id}")), format!("canva.com/{MASK}"));
        assert_eq!(host(&site(&format!("canva.com/design/{id}"))), "canva.com");
    }

    #[test]
    fn sites_keep_host_and_path_only() {
        assert_eq!(
            site("https://www.dndbeyond.com/classes/barbarian?ref=nav&token=abc#features"),
            "dndbeyond.com/classes/barbarian"
        );
        assert_eq!(site("dndbeyond.com/classes/"), "dndbeyond.com/classes");
        assert_eq!(site("http://user:pw@Example.COM:8080"), "example.com");
        assert_eq!(site("chrome://settings/passwords"), "");
        assert_eq!(site("file:///C:/notes.txt"), "");
        assert_eq!(site("about:blank"), "");
        assert!(
            site("https://x.test/reset/sch_1234567890123456789012345678901234567890123")
                .contains(MASK)
        );
        assert_eq!(host("dndbeyond.com/classes/barbarian"), "dndbeyond.com");
    }

    #[test]
    fn redacts_pem_assignments_and_app_tokens() {
        let input = "Hello\nTOKEN=\"abc def\"\n-----BEGIN PRIVATE KEY-----\nxyz\n-----END PRIVATE KEY-----\nsch_1234567890123456789012345678901234567890123";
        assert_eq!(
            scrub(input),
            (format!("Hello\nTOKEN={MASK}\n{MASK}\n{MASK}"), 3)
        );
        assert!(blocked(
            "browser.exe",
            "New Tab",
            "https://example.test/api-keys",
            &[]
        ));
    }
}
