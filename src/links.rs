use std::collections::HashSet;

use anyhow::{Context, Result, anyhow, ensure};
use url::Url;

pub(crate) const MAX_LINKS: usize = 1_000;
pub(crate) const MAX_LINK_BYTES: usize = 16 * 1024;

/// Read one URL per line, keeping the first occurrence of each normalized URL.
/// Blank lines and comments are skipped. Repeated URLs still count toward the limit.
pub fn parse_batch(input: &str) -> Result<Vec<String>> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    let mut count = 0;

    for (index, line) in input.lines().enumerate() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let number = index + 1;
        count += 1;
        ensure!(
            count <= MAX_LINKS,
            "Line {number}: a batch can contain at most {MAX_LINKS} URLs"
        );
        let link = normalize(line).map_err(|error| anyhow!("Line {number}: {error}"))?;
        if seen.insert(link.clone()) {
            links.push(link);
        }
    }
    Ok(links)
}

/// Return an absolute HTTP(S) URL suitable for a download request.
pub fn normalize(input: &str) -> Result<String> {
    let input = input.trim();
    ensure!(!input.is_empty(), "Expected a URL");
    ensure!(input.len() <= MAX_LINK_BYTES, "URL exceeds 16 KiB");
    ensure!(
        !input.chars().any(char::is_control),
        "URL contains a control character"
    );

    // The URL parser repairs missing slashes and discards empty userinfo.
    // Check the original authority before either can be normalized away.
    let (scheme, rest) = input
        .split_once("://")
        .context("Expected an absolute http:// or https:// URL")?;
    ensure!(
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"),
        "Only HTTP and HTTPS URLs are supported"
    );
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    ensure!(
        !authority.is_empty() && !authority.contains('\\'),
        "URL has a missing or invalid host"
    );
    ensure!(!authority.contains('@'), "URL credentials are not allowed");

    let mut url = Url::parse(input).map_err(|error| anyhow!("Invalid URL: {error}"))?;
    ensure!(url.has_host(), "URL is missing a host");
    // Rebuilding query pairs would change escaping in signed download links.
    url.set_fragment(None);
    ensure!(
        url.as_str().len() <= MAX_LINK_BYTES,
        "Normalized URL exceeds 16 KiB"
    );
    Ok(url.into())
}

/// A browser referrer is optional. Keep the page path only. Neither a query
/// token nor the file endpoint itself is a useful page to reopen later.
pub fn source_page(page: &str, file: &str) -> Option<String> {
    if page.len() > 8192 || page.contains(['?', '#', '\\']) || page != page.trim() {
        return None;
    }
    let page = normalize(page).ok()?;
    let mut endpoint = Url::parse(&normalize(file).ok()?).ok()?;
    endpoint.set_query(None);
    (page.len() <= 8192 && page != endpoint.as_str()).then_some(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_source_is_a_distinct_web_page_without_query_data() {
        let file = "https://files.test/download?key=redacted";
        assert_eq!(
            source_page("https://FILES.test:443/items/1", file).as_deref(),
            Some("https://files.test/items/1")
        );
        for page in [
            "file:///local",
            "https://files.test/download",
            "https://files.test/a?t=x",
            "https://files.test/#hidden",
            "https://name@files.test/",
            "http://a\\b/",
        ] {
            assert_eq!(source_page(page, file), None);
        }
    }

    #[test]
    fn preserves_query_order_and_escaping() {
        let link = "  HTTPS://Example.COM:443/a%2Fb c?b=%2B&a=1+2&a=%23#section  ";
        assert_eq!(
            normalize(link).unwrap(),
            "https://example.com/a%2Fb%20c?b=%2B&a=1+2&a=%23"
        );
    }

    #[test]
    fn accepts_local_hosts_and_at_signs_outside_the_authority() {
        for link in [
            "http://localhost:8080/@release",
            "http://127.0.0.1/?email=a@b",
            "http://[::1]:8888/",
            "https://intranet/file",
        ] {
            assert_eq!(normalize(link).unwrap(), link);
        }
    }

    #[test]
    fn rejects_userinfo_even_when_empty() {
        for link in [
            "https://user:password@example.com/",
            "http://user@example.com/",
            "https://:password@example.com/",
            "https://@example.com/",
            "https://:@example.com/",
        ] {
            assert!(normalize(link).is_err());
        }
    }

    #[test]
    fn rejects_invalid_urls_and_controls_before_parsing() {
        for link in [
            "",
            "example.com/file",
            "//example.com/",
            "file:///tmp/file",
            "ftp://example.com/",
            "https:/example.com/",
            "https:///example.com/",
            "http://?query",
            "http://example.com:65536/",
            "http://bad host/",
            "https://example.com\\other/",
            "https://exam\tple.com/",
            "https://example.com/\r\nfile",
            "https://example.com/\0",
            "https://example.com/#a\u{7f}",
        ] {
            assert!(normalize(link).is_err());
        }
    }

    #[test]
    fn reads_bom_comments_and_crlf_and_deduplicates_in_order() {
        assert_eq!(
            parse_batch("\u{feff}http://localhost").unwrap(),
            ["http://localhost/"]
        );
        let input = concat!(
            "\u{feff}  # downloads\r\n\r\n",
            " HTTPS://B.test:443#one \r\n",
            "http://a.test/file\n",
            "https://b.test/#two\n",
            "  # another comment\n",
            "https://b.test/?v=2",
        );
        assert_eq!(
            parse_batch(input).unwrap(),
            [
                "https://b.test/",
                "http://a.test/file",
                "https://b.test/?v=2"
            ]
        );
        assert!(parse_batch(" \n # comment\n").unwrap().is_empty());
    }

    #[test]
    fn reports_physical_line_without_echoing_private_data() {
        for bad in [
            "https://user:secret@private.test/file",
            "https://private.test:invalid/file?token=secret",
        ] {
            let input = format!("# header\nhttps://first.test/\n\n{bad}");
            let error = parse_batch(&input).unwrap_err();
            assert!(error.to_string().starts_with("Line 4: "));
            let detail = format!("{error:#}");
            assert!(!detail.contains("secret"));
            assert!(!detail.contains("private.test"));
            assert!(!detail.contains("first.test"));
        }
    }

    #[test]
    fn counts_url_lines_before_deduplication() {
        let mut input = "# comment\n\nhttps://example.com/\n".repeat(MAX_LINKS);
        assert_eq!(parse_batch(&input).unwrap(), ["https://example.com/"]);
        input.push_str("https://example.com/");
        assert!(parse_batch(&input).is_err());
    }

    #[test]
    fn limits_input_and_serialized_urls_by_bytes() {
        let prefix = "https://example.com/";
        let link = format!("{prefix}{}", "x".repeat(MAX_LINK_BYTES - prefix.len()));
        assert_eq!(normalize(&link).unwrap(), link);
        assert!(normalize(&format!("{link}#")).is_err());
        let expanded = format!("{prefix}{}", "\u{e9}".repeat(MAX_LINK_BYTES / 4));
        assert!(normalize(&expanded).is_err());
    }
}
