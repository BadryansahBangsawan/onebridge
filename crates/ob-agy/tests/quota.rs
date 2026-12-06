#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use ob_agy::render::{Style, bar, human_duration, render_snapshot, reset_label};
use ob_agy::usage::{fraction_of, parse_agy_usage, usage_score};

const NOW: i64 = 1_765_000_000_000; // 2026-12-05T12:00:00Z-ish

fn official_usage() -> serde_json::Value {
    serde_json::json!({
        "command": {
            "name": "usage",
            "data": {
                "description": "Within each group, models share a weekly limit and a 5-hour limit.",
                "groups": [
                    {
                        "name": "Gemini Models",
                        "description": "Models within this group: Gemini 4 Neon, Gemini 4 Carbon",
                        "buckets": [
                            {
                                "id": "gemini-weekly",
                                "name": "Weekly Limit Remaining",
                                "window": "weekly",
                                "remaining_fraction": 0.5,
                                "reset_time": "2026-12-12T06:05:14Z"
                            },
                            {
                                "id": "gemini-5h",
                                "name": "Five Hour Limit Remaining",
                                "window": "5h",
                                "remaining_fraction": 1.0,
                                "reset_time": "1970-01-01T00:00:00Z"
                            }
                        ]
                    },
                    {
                        "name": "Claude and GPT models",
                        "buckets": [
                            {
                                "id": "3p-weekly",
                                "name": "Weekly Limit Remaining",
                                "window": "weekly",
                                "reset_time": "2026-12-12T06:09:49Z"
                            },
                            {
                                "id": "3p-5h",
                                "name": "Five Hour Limit Remaining",
                                "window": "5h",
                                "remaining_fraction": 1.0,
                                "reset_time": "1970-01-01T00:00:00Z"
                            }
                        ]
                    }
                ]
            }
        }
    })
}

#[test]
fn maps_groups_buckets_fractions_and_resets() {
    let snapshot = parse_agy_usage(&official_usage().to_string(), "a@b.com", NOW).expect("parse");
    assert_eq!(snapshot.email, "a@b.com");
    assert_eq!(snapshot.source.as_deref(), Some("agy-usage"));
    assert!(snapshot.models.is_empty());
    let groups = snapshot.quota_groups.expect("groups");
    assert_eq!(groups.len(), 2);

    let gemini = &groups[0];
    assert_eq!(gemini.display_name, "Gemini Models");
    let weekly = &gemini.buckets[0];
    assert_eq!(weekly.bucket_id, "gemini-weekly");
    assert_eq!(weekly.display_name, "Weekly Limit Remaining");
    assert_eq!(weekly.window.as_deref(), Some("weekly"));
    assert_eq!(weekly.remaining_fraction, Some(0.5));
    assert_eq!(weekly.reset_time.as_deref(), Some("2026-12-12T06:05:14Z"));
    let expected_reset = ob_agy::clock::parse_rfc3339_ms("2026-12-12T06:05:14Z").expect("ts");
    assert_eq!(weekly.time_until_reset_ms, Some(expected_reset - NOW));
    // A full bucket with a 1970 reset gets no fake countdown.
    assert_eq!(gemini.buckets[1].reset_time, None);
    assert_eq!(gemini.buckets[1].time_until_reset_ms, None);

    let claude = &groups[1];
    // An omitted fraction with a future reset is proto3's encoding of zero.
    assert_eq!(claude.buckets[0].remaining_fraction, Some(0.0));
    assert_eq!(
        claude.buckets[0].reset_time.as_deref(),
        Some("2026-12-12T06:09:49Z")
    );
}

#[test]
fn finds_json_even_when_agy_prints_log_chatter_around_it() {
    let output = format!("checking quota...\n{}\nready", official_usage());
    let snapshot = parse_agy_usage(&output, "a@b.com", NOW).expect("parse");
    assert_eq!(snapshot.quota_groups.map(|groups| groups.len()), Some(2));
}

#[test]
fn throws_when_the_command_printed_no_json() {
    let error = parse_agy_usage("not signed in", "a@b.com", NOW).expect_err("no json");
    assert!(error.message().contains("did not print JSON"));
    // Schema-aware extraction: braces that are not a usage payload do not count.
    let error = parse_agy_usage("log {not json} more {x:1}", "a@b.com", NOW).expect_err("no usage");
    assert!(error.message().contains("did not print JSON"));
}

#[test]
fn reports_the_lowest_live_bucket_as_the_binding_score() {
    let snapshot = parse_agy_usage(&official_usage().to_string(), "a@b.com", NOW).expect("parse");
    let score = usage_score(&snapshot).expect("score");
    assert_eq!(score.fraction, 0.0);
    assert_eq!(score.group.as_deref(), Some("Claude and GPT models"));
    assert_eq!(score.window.as_deref(), Some("weekly"));
    let reset = ob_agy::clock::parse_rfc3339_ms("2026-12-12T06:09:49Z").expect("ts");
    assert_eq!(score.reset_ms, Some(reset - NOW));
}

#[test]
fn treats_a_group_with_no_fractions_as_unmetered() {
    let snapshot = parse_agy_usage(
        &serde_json::json!({
            "command": { "data": { "groups": [{ "name": "Unmetered", "buckets": [{ "id": "u", "name": "No limit" }] }] } }
        })
        .to_string(),
        "a@b.com",
        NOW,
    )
    .expect("parse");
    let score = usage_score(&snapshot).expect("score");
    assert_eq!(score.fraction, 1.0);
    assert_eq!(score.group, None);
}

#[test]
fn falls_back_to_legacy_per_model_snapshots() {
    let snapshot = ob_agy::Snapshot {
        email: "a@b.com".into(),
        models: vec![
            ob_agy::ModelQuota {
                label: "Gemini".into(),
                model_ids: vec!["g".into()],
                remaining_percentage: Some(0.3),
                is_exhausted: false,
                reset_time: None,
                time_until_reset_ms: Some(60_000),
                group_name: None,
            },
            ob_agy::ModelQuota {
                label: "Claude".into(),
                model_ids: vec!["c".into()],
                remaining_percentage: Some(0.8),
                is_exhausted: false,
                reset_time: None,
                time_until_reset_ms: None,
                group_name: None,
            },
        ],
        ..ob_agy::Snapshot::default()
    };
    let score = usage_score(&snapshot).expect("score");
    assert_eq!(score.fraction, 0.3);
    assert_eq!(score.reset_ms, Some(60_000));
}

#[test]
fn parses_fractions_and_treats_reset_only_buckets_as_zero() {
    assert_eq!(fraction_of(Some(0.2), None, NOW), Some(0.2));
    assert_eq!(
        fraction_of(None, Some("2026-12-06T00:00:00Z"), NOW),
        Some(0.0)
    );
    assert_eq!(fraction_of(None, Some("2020-01-01T00:00:00Z"), NOW), None);
    assert_eq!(fraction_of(None, None, NOW), None);
}

#[test]
fn formats_durations() {
    assert_eq!(human_duration(0), "now");
    assert_eq!(human_duration(30_000), "<1m");
    assert_eq!(human_duration(45 * 60_000), "45m");
    assert_eq!(human_duration(4 * 3_600_000 + 41 * 60_000), "4h 41m");
    assert_eq!(human_duration(50 * 3_600_000), "2d 2h");
}

#[test]
fn draws_a_fixed_width_bar_and_clamps_out_of_range_input() {
    let strip = |text: String| {
        text.chars()
            .filter(|ch| *ch == '█' || *ch == '░')
            .collect::<String>()
    };
    let style = Style::plain();
    assert_eq!(strip(bar(0.5, 10, style)), "█████░░░░░");
    assert_eq!(strip(bar(-1.0, 4, style)), "░░░░");
    assert_eq!(strip(bar(2.0, 4, style)), "████");
    assert_eq!(strip(bar(f64::NAN, 10, style)), "░░░░░░░░░░");
}

#[test]
fn renders_official_quota_groups() {
    let snapshot =
        parse_agy_usage(&official_usage().to_string(), "user@gmail.com", NOW).expect("parse");
    let rendered = render_snapshot(&snapshot, false, false, Style::plain());
    assert!(rendered.contains("user@gmail.com"));
    assert!(rendered.contains("Gemini Models"));
    assert!(rendered.contains("Weekly Limit Remaining"));
    assert!(rendered.contains("50%"));
    assert!(rendered.contains("Claude and GPT models"));
    assert!(rendered.contains("EXHAUSTED"));
    assert!(!rendered.contains("n/a"));
}

#[test]
fn hides_the_reset_countdown_on_a_full_bucket() {
    let style = Style::plain();
    assert_eq!(reset_label(Some(1.0), Some(5 * 3_600_000), style), "");
    assert!(reset_label(Some(0.72), Some(3_600_000), style).contains("resets in"));
    assert_eq!(reset_label(Some(0.5), None, style), "");
}
