//! Research cards (v0.3 phase 7): every plain-English failure, the hover detail, a card's details
//! opened, site pills in the trail and the sources, dark and light; and the raw cards with
//! plain-English errors off. PNGs for review when `GLASSBOX_UI_SNAPSHOT_DIR` is set.

use super::*;
use crate::actions::UiAction;
use crate::theme;
use glassbox_core::layout::PanelId;
use serde_json::{Value, json};

const S: &str = "research-cards";

/// A finished `WebFetch` of `url` at `t` that answered `response`.
fn fetch_ok(h: &Harness<'static, GlassBoxApp>, id: &str, url: &str, t: u64, response: Value) {
    let call = json!({"tool_name": "WebFetch", "tool_use_id": id,
        "tool_input": {"url": url, "prompt": "What does it say about viewports?"}});
    send_hook(h, S, "PreToolUse", call.clone(), t);
    let mut end = call;
    end["tool_response"] = response;
    send_hook(h, S, "PostToolUse", end, t + 900);
}

/// A research trail with every kind of failure, a good read, a redirect and two searches.
fn send_trail(h: &Harness<'static, GlassBoxApp>) {
    let t0 = glassbox_core::now_ms().saturating_sub(120_000);
    send_hook(
        h,
        S,
        "UserPromptSubmit",
        json!({"prompt": "How do egui viewports work?"}),
        t0,
    );
    let search = json!({"tool_name": "WebSearch", "tool_use_id": "s1",
        "tool_input": {"query": "egui multiple viewports"}});
    send_hook(h, S, "PreToolUse", search.clone(), t0 + 1_000);
    let mut end = search;
    end["tool_response"] = json!({"query": "egui multiple viewports", "durationSeconds": 1.4,
        "results": [{"tool_use_id": "x", "content": [
            {"title": "egui: an easy-to-use immediate mode GUI", "url": "https://github.com/emilk/egui"},
            {"title": "ViewportBuilder in egui - Rust", "url": "https://docs.rs/egui/latest/egui/viewport/"},
            {"title": "Window: open() method - Web APIs", "url": "https://developer.mozilla.org/en-US/docs/Web/API/Window/open"},
            {"title": "Multiple windows with eframe", "url": "https://someone.github.io/posts/eframe-windows"},
        ]}, "egui can show several native windows (viewports); each has a ViewportId."]});
    send_hook(h, S, "PostToolUse", end, t0 + 2_400);
    fetch_ok(
        h,
        "ok",
        "https://docs.rs/egui/latest/egui/viewport/",
        t0 + 3_000,
        json!({"url": "https://docs.rs/egui/latest/egui/viewport/", "code": 200, "codeText": "OK",
            "bytes": 34_816, "durationMs": 900,
            "result": "Each viewport has a **ViewportId**; `show_viewport_immediate` draws one."}),
    );
    let failures: [(&str, &str, &str); 7] = [
        (
            "blocked",
            "https://www.paywalled-news.com/2026/viewports",
            "Request failed with status code 403",
        ),
        (
            "missing",
            "https://docs.rs/egui/0.1.0/egui/viewport/",
            "Request failed with status code 404",
        ),
        (
            "slow",
            "https://slow-reports.org/egui",
            "timeout of 60000ms exceeded",
        ),
        (
            "limited",
            "https://api.forum-search.net/q?egui",
            "Request failed with status code 429",
        ),
        (
            "broken",
            "https://status.wiki-mirror.org/egui",
            "Request failed with status code 503",
        ),
        (
            "nohost",
            "https://nosuch-host.dev/egui",
            "getaddrinfo ENOTFOUND nosuch-host.dev",
        ),
        (
            "odd",
            "https://gitlab.com/gnome/gtk/-/issues",
            "Invalid URL",
        ),
    ];
    for (i, (id, url, error)) in failures.iter().enumerate() {
        let t = t0 + 5_000 + 2_000 * i as u64;
        send_call(
            h,
            S,
            id,
            (
                "WebFetch",
                json!({"url": url, "prompt": "What does it say?"}),
            ),
            t,
            Some((700, Some(error))),
        );
    }
    fetch_ok(
        h,
        "moved",
        "https://old-docs.org/egui",
        t0 + 20_000,
        json!({"url": "https://old-docs.org/egui", "code": 301, "codeText": "Moved Permanently",
            "bytes": 162, "durationMs": 300,
            "result": "REDIRECT DETECTED: The URL redirects to a different host.\n\nOriginal URL: https://old-docs.org/egui\nRedirect URL: https://new-docs.org/egui\nStatus: 301 Moved Permanently"}),
    );
    send_call(
        h,
        S,
        "s2",
        ("WebSearch", json!({"query": "egui viewport ids"})),
        t0 + 22_000,
        Some((500, Some("Web search error: too_many_requests"))),
    );
    send_hook(h, S, "Stop", json!({}), t0 + 25_000);
}

/// The Research panel brought forward.
fn show_research(h: &mut Harness<'static, GlassBoxApp>) {
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, UiAction::FocusPanel(PanelId::Research));
    for _ in 0..6 {
        h.step();
    }
}

/// Each failure is named in plain English on its card (the accessible label keeps the raw error).
fn assert_friendly(h: &Harness<'static, GlassBoxApp>) {
    for want in [
        "Couldn't read paywalled-news.com: Blocked (Request failed with status code 403)",
        "Couldn't read docs.rs: Not found (",
        "Couldn't read slow-reports.org: Timed out (",
        "Couldn't read api.forum-search.net: Rate limited (",
        "Couldn't read status.wiki-mirror.org: Site error (",
        "Couldn't read nosuch-host.dev: Couldn't reach (",
        "Couldn't read gitlab.com: Failed (Invalid URL)",
        "Read old-docs.org: Redirected",
        "Couldn't search \"egui viewport ids\": Rate limited (",
    ] {
        assert!(
            h.query_all_by_label_contains(want).next().is_some(),
            "a card reads {want:?}"
        );
    }
}

#[test]
fn research_cards_render() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let settings = Settings {
        seen_first_event: true,
        ..Settings::default()
    };
    let mut h = make_harness_with(1440.0, 1300.0, 1.0, data.path(), settings);
    send_trail(&h);
    wait_ingest(&mut h);
    for _ in 0..60 {
        h.step();
    }
    show_research(&mut h);
    assert_friendly(&h);
    save(&mut h, "research_cards_dark");

    // Hovering a failed card shows its raw details.
    let card = h
        .get_by_label_contains("Couldn't read docs.rs: Not found (")
        .rect();
    h.event(egui::Event::PointerMoved(card.center() + vec2(60.0, 0.0)));
    for _ in 0..30 {
        h.step();
    }
    save(&mut h, "research_cards_hover_detail");
    // A click on the card (not on its link) keeps them open in the card.
    let spot = egui::pos2(card.max.x - 40.0, card.max.y - 8.0);
    h.event(egui::Event::PointerMoved(spot));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: spot,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        });
    }
    for _ in 0..4 {
        h.step();
    }
    h.event(egui::Event::PointerGone);
    for _ in 0..4 {
        h.step();
    }
    let open = h
        .get_by_label_contains("Couldn't read docs.rs: Not found (")
        .rect();
    assert!(
        open.height() > card.height() + 20.0,
        "the details open in the card ({card:?} -> {open:?})"
    );
    save(&mut h, "research_cards_details_open");

    // Sources: one pill per site (the owner on code hosts).
    h.get_by_label("Sources").click();
    for _ in 0..4 {
        h.step();
    }
    for site in [
        "github.com/emilk",
        "docs.rs",
        "mozilla.org",
        "someone.github.io",
    ] {
        assert!(
            h.query_all_by_label(site).next().is_some(),
            "a source row for {site}"
        );
    }
    save(&mut h, "research_cards_sources_dark");

    // Light.
    h.input_mut().system_theme = Some(egui::Theme::Light);
    h.step();
    assert!(!theme::palette().dark);
    for _ in 0..3 {
        h.step();
    }
    save(&mut h, "research_cards_sources_light");
    h.get_by_label("Trail").click();
    for _ in 0..4 {
        h.step();
    }
    save(&mut h, "research_cards_light");

    // Plain-English errors off: the raw errors and status lines, as in 0.2.
    h.state_mut().test_settings_mut().research_friendly_errors = false;
    for _ in 0..4 {
        h.step();
    }
    assert!(
        h.query_all_by_label_contains(": Not found (")
            .next()
            .is_none(),
        "no plain-English names"
    );
    assert!(
        h.query_all_by_label_contains("Couldn't read docs.rs: Request failed with status code 404")
            .next()
            .is_some()
    );
    save(&mut h, "research_cards_raw_light");
    h.input_mut().system_theme = Some(egui::Theme::Dark);
    for _ in 0..3 {
        h.step();
    }
    save(&mut h, "research_cards_raw_dark");
    settle_idle(&mut h, "research cards");

    // The HUD's research line: the page being read now, as a site pill (while the capsule's
    // headline names another call).
    h.state_mut().test_settings_mut().research_friendly_errors = true;
    let read = json!({"tool_name": "WebFetch", "tool_use_id": "now",
        "tool_input": {"url": "https://github.com/emilk/egui/issues/1", "prompt": "Is it fixed?"}});
    send_hook(&h, S, "PreToolUse", read, glassbox_core::now_ms());
    let build = json!({"tool_name": "Bash", "tool_use_id": "build",
        "tool_input": {"command": "cargo build"}});
    send_hook(&h, S, "PreToolUse", build, glassbox_core::now_ms() + 50);
    wait_ingest(&mut h);
    enter_hud(&mut h);
    hover_expand(&mut h);
    save(&mut h, "research_cards_hud_pill");
}

/// The activity feed's research chips name failures as the Research panel does ("Not found",
/// "Blocked", "Rate limited" for the failed search), with the raw error in the chip's hover; with
/// plain-English errors off they read "failed" as in 0.2.
#[test]
fn feed_chips_name_failures_plainly() {
    let _gpu = gpu_lock();
    if !gpu_available() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let settings = Settings {
        seen_first_event: true,
        ..Settings::default()
    };
    let mut h = make_harness_with(1440.0, 1300.0, 1.0, data.path(), settings);
    send_trail(&h);
    wait_ingest(&mut h);
    for _ in 0..60 {
        h.step();
    }
    let ctx = h.ctx.clone();
    h.state_mut()
        .test_apply(&ctx, UiAction::FocusPanel(PanelId::Activity));
    for _ in 0..6 {
        h.step();
    }
    for want in [
        "Blocked: show in Research",
        "Not found: show in Research",
        "Timed out: show in Research",
        "Site error: show in Research",
        "Couldn't reach: show in Research",
        "Rate limited: show in Research",
        "200 \u{b7} 34 KB: show in Research",
    ] {
        assert!(
            h.query_all_by_label(want).next().is_some(),
            "a feed chip reads {want:?}"
        );
    }
    assert!(
        h.query_all_by_label("failed: show in Research")
            .next()
            .is_none(),
        "no raw failure chips"
    );
    save(&mut h, "feed_chips_friendly");

    // The hover keeps what it means and the raw error.
    let chip = h.get_by_label("Not found: show in Research").rect();
    h.event(egui::Event::PointerMoved(chip.center()));
    for _ in 0..30 {
        h.step();
    }
    assert!(
        h.query_all_by_label_contains(
            "The page is not there.\nRequest failed with status code 404"
        )
        .next()
        .is_some(),
        "the chip's hover has the raw error: {:?}",
        h.query_all_by_label_contains("not there")
            .filter_map(|n| n.accesskit_node().label())
            .collect::<Vec<_>>()
    );
    save(&mut h, "feed_chips_friendly_hover");
    h.event(egui::Event::PointerGone);
    for _ in 0..4 {
        h.step();
    }

    // Off: the raw chips, unchanged.
    h.state_mut().test_settings_mut().research_friendly_errors = false;
    for _ in 0..4 {
        h.step();
    }
    assert!(
        h.query_all_by_label("Not found: show in Research")
            .next()
            .is_none(),
        "no plain-English names"
    );
    assert!(
        h.query_all_by_label("failed: show in Research")
            .next()
            .is_some(),
        "the raw chips are back"
    );
    save(&mut h, "feed_chips_raw");
}
