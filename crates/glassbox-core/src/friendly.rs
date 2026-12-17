//! Plain-English names for failed research steps.
//!
//! A failed search, page fetch or browser step reports its failure in many ways: an HTTP status
//! (`404`), Claude Code's `WebFetch` wording ("Request failed with status code 403"), a browser's
//! network error (`net::ERR_NAME_NOT_RESOLVED`), a fetch MCP server's robots.txt refusal, a
//! search service's error code (`too_many_requests`). [`classify`] reads the status code and the
//! error text and names the failure in one or two words ([`Failure::label`]): "Blocked",
//! "Not found", "Timed out", "Rate limited", "Site error", "Couldn't reach", "Redirected", or a
//! plain "Failed" when it cannot tell.
//!
//! It is pure. The raw text stays where it was: the Research panel shows it on hover and in the
//! card's details.

/// What kind of failure a research step ran into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Failure {
    /// The site refused: 401, 403, a login, a paywall, robots.txt, a bot check, a blocked domain.
    Blocked,
    /// 404, 410: the page is not there.
    NotFound,
    /// 408, or the request ran out of time.
    TimedOut,
    /// 429, or a quota ran out.
    RateLimited,
    /// 5xx: the site (or the search service) broke.
    SiteError,
    /// No connection: DNS, refused or reset connections, TLS and certificate errors.
    Unreachable,
    /// The page moved elsewhere (a 3xx, too many redirects, a cross-host redirect).
    Redirected,
    /// Something else.
    Failed,
}

impl Failure {
    /// Every kind, in the order the docs list them.
    pub const ALL: [Failure; 8] = [
        Failure::Blocked,
        Failure::NotFound,
        Failure::TimedOut,
        Failure::RateLimited,
        Failure::SiteError,
        Failure::Unreachable,
        Failure::Redirected,
        Failure::Failed,
    ];

    /// The short name shown on a card: "Blocked", "Not found", …
    pub fn label(self) -> &'static str {
        match self {
            Failure::Blocked => "Blocked",
            Failure::NotFound => "Not found",
            Failure::TimedOut => "Timed out",
            Failure::RateLimited => "Rate limited",
            Failure::SiteError => "Site error",
            Failure::Unreachable => "Couldn't reach",
            Failure::Redirected => "Redirected",
            Failure::Failed => "Failed",
        }
    }

    /// One sentence about it, for the hover.
    pub fn hint(self) -> &'static str {
        match self {
            Failure::Blocked => {
                "The site refused the request (a login, paywall, robots.txt or bot check)."
            }
            Failure::NotFound => "The page is not there.",
            Failure::TimedOut => "The site took too long to answer.",
            Failure::RateLimited => {
                "Too many requests: the site or the search service asked to slow down."
            }
            Failure::SiteError => "The site had an error of its own.",
            Failure::Unreachable => {
                "No connection to the site (its name, the network or its certificate)."
            }
            Failure::Redirected => "The page sent the request somewhere else.",
            Failure::Failed => "The step failed.",
        }
    }
}

/// Names the failure of a research step from its HTTP status (`code`, when the tool reported
/// one) and its error text. A status of 300 or more decides; below that, or without one, the
/// text does (a status named in the text counts as one).
pub fn classify(code: Option<u16>, error: &str) -> Failure {
    let lower = error.to_ascii_lowercase();
    if let Some(f) = code
        .filter(|c| *c >= 300)
        .or_else(|| status_in(&lower))
        .and_then(by_status)
    {
        return f;
    }
    by_text(&lower)
}

/// The failure an HTTP status names, if it names one.
fn by_status(code: u16) -> Option<Failure> {
    Some(match code {
        401 | 402 | 403 | 407 | 451 | 999 => Failure::Blocked,
        404 | 410 => Failure::NotFound,
        408 => Failure::TimedOut,
        429 => Failure::RateLimited,
        300..=399 => Failure::Redirected,
        500..=599 => Failure::SiteError,
        400..=499 => Failure::Failed,
        _ => return None,
    })
}

/// Words before a number that make it a status ("status code 404", "HTTP 403", "received status
/// 429").
const STATUS_WORDS: [&str; 8] = [
    "status", "http", "code", "error", "returned", "response", "received", "got",
];

/// Reason phrases after a number that make it a status ("404 Not Found").
const REASONS: [&str; 12] = [
    "not found",
    "forbidden",
    "unauthorized",
    "too many",
    "internal",
    "bad gateway",
    "service unavailable",
    "gateway",
    "gone",
    "moved",
    "request timeout",
    "payment required",
];

/// A status code named in (lowercase) error text: a three-digit number from 300 to 599 (or
/// 999), standing alone (not inside a URL, a port or a longer number), right after a status word
/// or right before a reason phrase.
fn status_in(lower: &str) -> Option<u16> {
    let b = lower.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i - start != 3 {
            continue;
        }
        let before = start.checked_sub(1).map(|j| b[j]);
        let after = b.get(i).copied();
        let alone = !before
            .is_some_and(|c| c.is_ascii_alphanumeric() || b"/-._:@%#=&?".contains(&c))
            && !after.is_some_and(|c| c.is_ascii_alphanumeric() || b"/-_%".contains(&c))
            && !(after == Some(b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit));
        if !alone {
            continue;
        }
        let Ok(n) = lower[start..i].parse::<u16>() else {
            continue;
        };
        if !((300..600).contains(&n) || n == 999) {
            continue;
        }
        let mut from = start.saturating_sub(24);
        while !lower.is_char_boundary(from) {
            from += 1;
        }
        let head = lower[from..start].trim_end_matches([' ', ':', '(', '[', '"', '\'', '=']);
        let tail = lower[i..].trim_start_matches([' ', ')', ']', '"', '\'', ':', '-', ',']);
        // "status code 404", or "HTTP/1.1 503".
        let worded = STATUS_WORDS.iter().any(|w| head.ends_with(w))
            || head
                .rsplit(' ')
                .next()
                .is_some_and(|last| last.starts_with("http/"));
        if worded || REASONS.iter().any(|r| tail.starts_with(r)) {
            return Some(n);
        }
    }
    None
}

/// Phrases, per kind, checked in this order (the first kind with a match wins). Connection
/// failures come before "not found" so that "domain not found" or `ENOTFOUND` is not read as a
/// missing page, and before "blocked" so that a robots.txt check that could not connect is not
/// read as a refusal.
const PHRASES: [(Failure, &[&str]); 7] = [
    (
        Failure::RateLimited,
        &[
            "rate limit",
            "ratelimit",
            "rate_limit",
            "too many requests",
            "too_many_requests",
            "quota",
            "max_uses_exceeded",
            "throttl",
            "slow down",
        ],
    ),
    (
        Failure::TimedOut,
        &[
            "timed out",
            "timeout",
            "time out",
            "timed_out",
            "deadline exceeded",
            "took too long",
            "etimedout",
        ],
    ),
    (
        Failure::Unreachable,
        &[
            "enotfound",
            "eai_again",
            "getaddrinfo",
            "dns",
            "name_not_resolved",
            "name not resolved",
            "could not resolve",
            "couldn't resolve",
            "could not be resolved",
            "unknown host",
            "domain not found",
            "host not found",
            "server not found",
            "no such host",
            "econnrefused",
            "connection refused",
            "econnreset",
            "connection reset",
            "connection closed",
            "connection_closed",
            "connection_failed",
            "connection issue",
            "err_connection",
            "err_address_unreachable",
            "err_internet_disconnected",
            "err_network",
            "err_cert",
            "err_ssl",
            "network error",
            "network is unreachable",
            "network_error",
            "socket hang up",
            "unable to connect",
            "failed to connect",
            "could not connect",
            "couldn't connect",
            "failed to establish",
            "host unreachable",
            "ehostunreach",
            "enetunreach",
            "no route to host",
            "certificate",
            "ssl",
            "tls",
            "fetch failed",
            "offline",
        ],
    ),
    (
        Failure::Redirected,
        &["redirect", "moved permanently", "moved temporarily"],
    ),
    (
        Failure::Blocked,
        &[
            "forbidden",
            "unauthorized",
            "unauthorised",
            "access denied",
            "permission denied",
            "not allowed",
            "disallowed",
            "robots",
            "paywall",
            "subscribe to",
            "subscription required",
            "login required",
            "log in to",
            "sign in to",
            "captcha",
            "are you a robot",
            "verify you are human",
            "are you human",
            "enable javascript and cookies",
            "blocked",
            "unable to verify if domain",
            "claude code is unable to fetch",
            "cloudflare",
            "bot protection",
            "content policy",
        ],
    ),
    (
        Failure::NotFound,
        &[
            "not found",
            "not_found",
            "notfound",
            "does not exist",
            "doesn't exist",
            "no such",
            "no longer available",
            "gone",
        ],
    ),
    (
        Failure::SiteError,
        &[
            "internal server error",
            "internal error",
            "bad gateway",
            "service unavailable",
            "unavailable",
            "server error",
            "overloaded",
            "upstream",
        ],
    ),
];

/// The failure (lowercase) error text names, or [`Failure::Failed`].
fn by_text(lower: &str) -> Failure {
    PHRASES
        .iter()
        .find(|(_, words)| words.iter().any(|w| lower.contains(w)))
        .map_or(Failure::Failed, |(f, _)| *f)
}

#[cfg(test)]
mod tests {
    use super::*;

    use Failure::*;

    /// Real-world failure texts (Claude Code's `WebFetch` and `WebSearch`, Codex web search,
    /// browser MCP tools such as Claude in Chrome and Playwright, the fetch MCP server, search
    /// MCP servers) and what they read as.
    const TABLE: &[(Option<u16>, &str, Failure)] = &[
        // Claude Code WebFetch.
        (None, "Request failed with status code 404", NotFound),
        (None, "Request failed with status code 403", Blocked),
        (None, "Request failed with status code 401", Blocked),
        (None, "Request failed with status code 410", NotFound),
        (None, "Request failed with status code 429", RateLimited),
        (None, "Request failed with status code 500", SiteError),
        (None, "Request failed with status code 502", SiteError),
        (None, "Request failed with status code 503", SiteError),
        (None, "Request failed with status code 408", TimedOut),
        (None, "Request failed with status code 400", Failed),
        (Some(404), "HTTP 404 Not Found", NotFound),
        (Some(403), "HTTP 403 Forbidden", Blocked),
        (Some(451), "HTTP 451 Unavailable For Legal Reasons", Blocked),
        (Some(521), "HTTP 521", SiteError),
        (Some(301), "", Redirected),
        (Some(200), "Invalid URL", Failed),
        (
            None,
            "<tool_use_error>Request failed with status code 404</tool_use_error>",
            NotFound,
        ),
        (None, "Error: Request failed with status code 999", Blocked),
        (None, "timeout of 60000ms exceeded", TimedOut),
        (None, "Request timed out", TimedOut),
        (
            None,
            "Unable to fetch: Request timed out after 30 seconds",
            TimedOut,
        ),
        (None, "getaddrinfo ENOTFOUND nosuch.example", Unreachable),
        (None, "connect ECONNREFUSED 127.0.0.1:443", Unreachable),
        (None, "read ECONNRESET", Unreachable),
        (None, "socket hang up", Unreachable),
        (None, "unable to verify the first certificate", Unreachable),
        (
            None,
            "self signed certificate in certificate chain",
            Unreachable,
        ),
        (None, "Maximum number of redirects exceeded", Redirected),
        (None, "Too many redirects", Redirected),
        (
            None,
            "Unable to verify if domain example.com is safe to fetch. This may be due to network restrictions or enterprise security policies blocking claude.ai.",
            Blocked,
        ),
        (
            None,
            "Claude Code is unable to fetch from www.reddit.com",
            Blocked,
        ),
        (
            None,
            "Domain example.com is not allowed to be fetched",
            Blocked,
        ),
        (None, "Domain www.example.com is blocked", Blocked),
        (None, "Invalid URL", Failed),
        (None, "The page is behind a paywall", Blocked),
        (
            None,
            "Please enable JavaScript and cookies to continue",
            Blocked,
        ),
        (
            None,
            "Verify you are human by completing the action below.",
            Blocked,
        ),
        // Claude Code WebSearch (server-side search errors).
        (None, "Web search error: too_many_requests", RateLimited),
        (None, "Web search error: max_uses_exceeded", RateLimited),
        (None, "Web search error: unavailable", SiteError),
        (None, "Web search error: query_too_long", Failed),
        (None, "Web search error: invalid_tool_input", Failed),
        (None, "Search service unavailable", SiteError),
        (None, "API Error: 529 Overloaded", SiteError),
        // Codex web search and OpenAI-side failures.
        (None, "web search failed", Failed),
        (None, "429 Too Many Requests", RateLimited),
        (
            None,
            "Rate limit reached for gpt-5 in organization org-x",
            RateLimited,
        ),
        (
            None,
            "stream disconnected before completion: error sending request",
            Failed,
        ),
        (
            None,
            "error sending request for url (https://example.com/): operation timed out",
            TimedOut,
        ),
        (
            None,
            "error sending request: dns error: failed to lookup address information",
            Unreachable,
        ),
        (
            None,
            "HTTP status client error (404 Not Found) for url (https://example.com/x)",
            NotFound,
        ),
        (
            None,
            "HTTP status server error (502 Bad Gateway) for url (https://example.com/)",
            SiteError,
        ),
        // Browser MCP tools (Chrome DevTools, Playwright, Claude in Chrome).
        (
            None,
            "net::ERR_NAME_NOT_RESOLVED at https://nosuch.example/",
            Unreachable,
        ),
        (
            None,
            "net::ERR_CONNECTION_REFUSED at http://localhost:3000/",
            Unreachable,
        ),
        (
            None,
            "net::ERR_CONNECTION_TIMED_OUT at https://example.com/",
            TimedOut,
        ),
        (None, "net::ERR_TIMED_OUT", TimedOut),
        (
            None,
            "net::ERR_CERT_AUTHORITY_INVALID at https://self-signed.example/",
            Unreachable,
        ),
        (None, "net::ERR_SSL_PROTOCOL_ERROR", Unreachable),
        (
            None,
            "net::ERR_TOO_MANY_REDIRECTS at https://loop.example/",
            Redirected,
        ),
        (None, "net::ERR_BLOCKED_BY_CLIENT", Blocked),
        (None, "net::ERR_BLOCKED_BY_RESPONSE", Blocked),
        (None, "net::ERR_INTERNET_DISCONNECTED", Unreachable),
        (
            None,
            "net::ERR_ABORTED at https://example.com/file.pdf",
            Failed,
        ),
        (None, "page.goto: Timeout 30000ms exceeded.", TimedOut),
        (None, "Navigation timeout of 30000 ms exceeded", TimedOut),
        (None, "Navigation failed because page crashed!", Failed),
        (
            None,
            "Action 2 (navigate) failed: Cannot access a chrome:// URL",
            Failed,
        ),
        (None, "Frame with ID 0 is showing error page", Failed),
        (None, "No tab available", Failed),
        // The fetch MCP server.
        (
            None,
            "Failed to fetch https://example.com/x - status code 404",
            NotFound,
        ),
        (
            None,
            "When fetching robots.txt (https://example.com/robots.txt), received status 403 so assuming that autonomous fetching is not allowed",
            Blocked,
        ),
        (
            None,
            "The sites robots.txt (https://example.com/robots.txt), specifies that autonomous fetching of this page is not allowed",
            Blocked,
        ),
        (
            None,
            "Failed to fetch robots.txt https://example.com/robots.txt due to a connection issue",
            Unreachable,
        ),
        // Search and scraping MCP servers.
        (
            None,
            "Request failed with status code 402: Insufficient credits",
            Blocked,
        ),
        (
            None,
            "Firecrawl error: Rate limit exceeded. Consumed (req/min): 21",
            RateLimited,
        ),
        (None, "Tavily API error: 432 plan limit", Failed),
        (
            None,
            "Exa search error: 500 Internal Server Error",
            SiteError,
        ),
        (
            None,
            "Brave Search API error: 422 Unprocessable Entity",
            Failed,
        ),
        (None, "Error: Resource not found", NotFound),
        (
            None,
            "The requested page no longer exists (410 Gone)",
            NotFound,
        ),
        (None, "Library not found: no-such-lib", NotFound),
        // Numbers that are not statuses.
        (None, "Took 503 ms and failed", Failed),
        (
            None,
            "Failed to parse https://example.com/404-guide",
            Failed,
        ),
        (None, "Failed at https://example.com/page/404", Failed),
        (None, "listen on port 8443 failed", Failed),
        (None, "", Failed),
    ];

    #[test]
    fn real_failure_texts_read_plainly() {
        let mut wrong = Vec::new();
        for (code, text, want) in TABLE {
            let got = classify(*code, text);
            if got != *want {
                wrong.push(format!("{code:?} {text:?}: {got:?}, want {want:?}"));
            }
        }
        assert!(wrong.is_empty(), "misread:\n{}", wrong.join("\n"));
    }

    #[test]
    fn every_kind_has_a_label_and_a_hint() {
        for f in Failure::ALL {
            assert!(!f.label().is_empty() && f.label().len() <= 14, "{f:?}");
            assert!(f.hint().ends_with('.'), "{f:?}");
        }
        assert_eq!(Unreachable.label(), "Couldn't reach");
    }

    #[test]
    fn a_status_decides_over_the_text() {
        // A 404 whose text talks about a timeout is still a missing page.
        assert_eq!(classify(Some(404), "timed out"), NotFound);
        // A success code leaves it to the text.
        assert_eq!(classify(Some(200), "Request timed out"), TimedOut);
        // Status ranges.
        assert_eq!(classify(Some(307), ""), Redirected);
        assert_eq!(classify(Some(599), ""), SiteError);
        assert_eq!(classify(Some(418), ""), Failed);
    }

    #[test]
    fn statuses_are_found_only_where_text_names_them() {
        assert_eq!(status_in("request failed with status code 404"), Some(404));
        assert_eq!(status_in("http/1.1 503 service unavailable"), Some(503));
        assert_eq!(status_in("(404 not found)"), Some(404));
        assert_eq!(status_in("got 429"), Some(429));
        assert_eq!(status_in("https://example.com/404"), None);
        assert_eq!(status_in("127.0.0.1:443"), None);
        assert_eq!(status_in("version 4.04"), None);
        assert_eq!(status_in("4040 bytes"), None);
        assert_eq!(status_in("503 ms"), None);
        assert_eq!(status_in("ünïcödé 404 not found"), Some(404));
    }
}
