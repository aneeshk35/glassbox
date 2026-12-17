//! How a website is named in the research views: its registrable domain.
//!
//! The Research panel shows a site as a pill: a letter badge and a short name. The name is the
//! registrable domain of the URL's host ([`registrable`]: `developer.mozilla.org` →
//! `mozilla.org`, `news.bbc.co.uk` → `bbc.co.uk`, `docs.rs` stays), without `www.`. On hosts
//! where every account is its own site, the account stays in the name: a subdomain of a shared
//! host (`someone.github.io`), or the first path segment on a code host (`github.com/rust-lang`,
//! [`site`]). The full URL is shown on hover.
//!
//! There is no public suffix list: country domains with a short second level (`co.uk`,
//! `com.au`, `ac.jp`) and a short list of shared hosts cover the sites research meets. All
//! functions are pure.

use crate::research::domain;

/// Hosts whose subdomains are separate sites (`someone.github.io`), and the documentation
/// domains of the examples (`docs.example.org`): the subdomain is part of the site's name.
pub const SHARED_HOSTS: [&str; 17] = [
    "github.io",
    "gitlab.io",
    "substack.com",
    "medium.com",
    "wordpress.com",
    "blogspot.com",
    "vercel.app",
    "netlify.app",
    "pages.dev",
    "web.app",
    "firebaseapp.com",
    "herokuapp.com",
    "readthedocs.io",
    "notion.site",
    "example.com",
    "example.org",
    "example.net",
];

/// Code hosts: the first path segment (the owner) is part of the site's name.
pub const CODE_HOSTS: [&str; 6] = [
    "github.com",
    "gitlab.com",
    "codeberg.org",
    "bitbucket.org",
    "huggingface.co",
    "sr.ht",
];

/// First path segments on a code host that are pages or sections of the host, not owners
/// (Hugging Face puts `datasets/`, `models/`, `papers/` and `spaces/` before the owner).
const NOT_OWNERS: [&str; 28] = [
    "about",
    "api",
    "apps",
    "blog",
    "collections",
    "contact",
    "datasets",
    "docs",
    "enterprise",
    "explore",
    "features",
    "issues",
    "login",
    "marketplace",
    "models",
    "new",
    "notifications",
    "orgs",
    "papers",
    "pricing",
    "pulls",
    "search",
    "settings",
    "signup",
    "spaces",
    "sponsors",
    "topics",
    "trending",
];

/// Second-level labels under a two-letter country domain that are not sites themselves
/// (`co.uk`, `com.au`, `ac.jp`).
const COUNTRY_SECOND_LEVELS: [&str; 18] = [
    "ac", "co", "com", "edu", "go", "gob", "gov", "gv", "ltd", "mil", "ne", "net", "nhs", "nic",
    "or", "org", "plc", "sch",
];

/// The registrable domain of `host` (lowercase, no `www.`, as [`domain`] gives it): the label
/// before the public suffix and the suffix. A subdomain of a [`SHARED_HOSTS`] entry keeps its
/// label. IP addresses, `localhost` and single labels are returned as they are.
pub fn registrable(host: &str) -> &str {
    if host.is_empty()
        || host.contains(':')
        || host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return host;
    }
    for shared in SHARED_HOSTS {
        if let Some(sub) = host.strip_suffix(shared).and_then(|d| d.strip_suffix('.'))
            && let Some(label) = sub.rsplit('.').next().filter(|l| !l.is_empty())
        {
            let keep = label.len() + 1 + shared.len();
            return &host[host.len() - keep..];
        }
    }
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    let keep = match labels.as_slice() {
        [.., a, b, c] if c.len() == 2 && COUNTRY_SECOND_LEVELS.contains(b) && !a.is_empty() => 3,
        _ => 2,
    };
    if n <= keep {
        return host;
    }
    let cut: usize = labels[..n - keep].iter().map(|l| l.len() + 1).sum();
    &host[cut..]
}

/// The site name a letter badge is drawn from: the first label of the registrable domain
/// (`developer.mozilla.org` → `mozilla`, `bbc.co.uk` → `bbc`, `someone.github.io` →
/// `someone`).
pub fn site_label(host: &str) -> &str {
    let r = registrable(site_host(host));
    r.split('.').find(|l| !l.is_empty()).unwrap_or("")
}

/// A URL's site, as its pill names it: the registrable domain of its host, and on a code host
/// the owner (`https://github.com/rust-lang/rust/issues` → `github.com/rust-lang`). `""` when
/// the URL has no host.
pub fn site(url: &str) -> String {
    let host = domain(url);
    if host.is_empty() {
        return String::new();
    }
    let reg = registrable(&host);
    if CODE_HOSTS.contains(&reg)
        && let Some(owner) = owner(url)
    {
        return format!("{reg}/{owner}");
    }
    reg.to_string()
}

/// The host part of a site name (`github.com/rust-lang` → `github.com`).
pub fn site_host(site: &str) -> &str {
    site.split('/').next().unwrap_or(site)
}

/// The first path segment of `url`, when it can be an account name.
fn owner(url: &str) -> Option<&str> {
    let rest = url.trim();
    let rest = rest.split_once("://").map_or(rest, |(_, r)| r);
    let path = &rest[rest.find('/')?..];
    let seg = path
        .trim_start_matches('/')
        .split(['/', '?', '#'])
        .next()?
        .trim();
    let ok = !seg.is_empty()
        && seg.len() <= 40
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
        && !seg.starts_with('.')
        && !NOT_OWNERS.contains(&seg.to_ascii_lowercase().as_str());
    ok.then_some(seg.trim_start_matches('~'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registrable_domains() {
        for (host, want) in [
            ("docs.rs", "docs.rs"),
            ("developer.mozilla.org", "mozilla.org"),
            ("en.m.wikipedia.org", "wikipedia.org"),
            ("news.bbc.co.uk", "bbc.co.uk"),
            ("bbc.co.uk", "bbc.co.uk"),
            ("shop.example.com.au", "example.com.au"),
            ("someone.github.io", "someone.github.io"),
            ("a.b.someone.github.io", "someone.github.io"),
            ("github.io", "github.io"),
            ("docs.example.org", "docs.example.org"),
            ("blog.rust-lang.org", "rust-lang.org"),
            ("localhost", "localhost"),
            ("127.0.0.1", "127.0.0.1"),
            ("[::1]", "[::1]"),
            ("dev.to", "dev.to"),
            ("x.io", "x.io"),
            ("", ""),
        ] {
            assert_eq!(registrable(host), want, "{host}");
        }
    }

    #[test]
    fn sites_name_the_registrable_domain_and_code_owners() {
        for (url, want) in [
            ("https://www.docs.rs/egui/latest/", "docs.rs"),
            (
                "https://developer.mozilla.org/en-US/docs/Web",
                "mozilla.org",
            ),
            (
                "https://github.com/rust-lang/rust/issues/1",
                "github.com/rust-lang",
            ),
            ("https://www.github.com/emilk", "github.com/emilk"),
            ("https://github.com/", "github.com"),
            ("https://github.com/search?q=egui", "github.com"),
            ("https://github.com/topics/rust", "github.com"),
            ("https://gitlab.com/gnome/gtk", "gitlab.com/gnome"),
            ("https://huggingface.co/datasets/squad", "huggingface.co"),
            (
                "https://huggingface.co/spaces/someone/app",
                "huggingface.co",
            ),
            (
                "https://huggingface.co/models?sort=trending",
                "huggingface.co",
            ),
            ("https://huggingface.co/papers/2401.00001", "huggingface.co"),
            (
                "https://huggingface.co/openai/whisper",
                "huggingface.co/openai",
            ),
            ("https://git.sr.ht/~sircmpwn/hare", "sr.ht/sircmpwn"),
            ("https://gist.github.com/someone/abc", "github.com/someone"),
            ("https://someone.github.io/blog/post", "someone.github.io"),
            ("https://news.bbc.co.uk/2/hi", "bbc.co.uk"),
            ("http://localhost:3000/x", "localhost"),
            ("not a url", ""),
            ("", ""),
        ] {
            assert_eq!(site(url), want, "{url}");
        }
    }

    #[test]
    fn badge_labels() {
        assert_eq!(site_label("developer.mozilla.org"), "mozilla");
        assert_eq!(site_label("bbc.co.uk"), "bbc");
        assert_eq!(site_label("docs.rs"), "docs");
        assert_eq!(site_label("localhost"), "localhost");
        assert_eq!(site_label("someone.github.io"), "someone");
        assert_eq!(site_label("docs.example.org"), "docs");
        assert_eq!(site_label("blog.example.net"), "blog");
        assert_eq!(site_label("github.io"), "github");
        assert_eq!(site_label("github.com/rust-lang"), "github");
        assert_eq!(site_host("github.com/rust-lang"), "github.com");
        assert_eq!(site_host("docs.rs"), "docs.rs");
    }
}
