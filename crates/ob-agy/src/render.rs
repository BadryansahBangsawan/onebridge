//! Terminal rendering helpers. Colour is opt-in so tests compare plain text and
//! piped output stays machine-readable.

use crate::usage::Snapshot;

#[derive(Debug, Clone, Copy, Default)]
pub struct Style {
    pub color: bool,
}

impl Style {
    pub fn plain() -> Self {
        Self { color: false }
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.color {
            format!("\u{1b}[{code}m{text}\u{1b}[0m")
        } else {
            text.to_string()
        }
    }

    pub fn dim(&self, text: impl AsRef<str>) -> String {
        self.paint("2", text.as_ref())
    }

    pub fn bold(&self, text: impl AsRef<str>) -> String {
        self.paint("1", text.as_ref())
    }

    pub fn green(&self, text: impl AsRef<str>) -> String {
        self.paint("32", text.as_ref())
    }

    pub fn yellow(&self, text: impl AsRef<str>) -> String {
        self.paint("33", text.as_ref())
    }

    pub fn red(&self, text: impl AsRef<str>) -> String {
        self.paint("31", text.as_ref())
    }

    pub fn cyan(&self, text: impl AsRef<str>) -> String {
        self.paint("36", text.as_ref())
    }
}

/// A full bucket's reset is "now + window"; at 100% that countdown is static noise.
pub fn reset_label(fraction: Option<f64>, ms: Option<i64>, style: Style) -> String {
    match ms {
        None | Some(0) => String::new(),
        Some(_) if fraction.is_some_and(|fraction| fraction >= 1.0) => String::new(),
        Some(ms) => style.dim(format!("resets in {}", human_duration(ms))),
    }
}

pub fn human_duration(ms: i64) -> String {
    if ms <= 0 {
        return "now".to_string();
    }
    let minutes = ms / 60_000;
    let hours = minutes / 60;
    let days = hours / 24;
    if days > 0 {
        format!("{days}d {}h", hours % 24)
    } else if hours > 0 {
        format!("{hours}h {}m", minutes % 60)
    } else if minutes > 0 {
        format!("{minutes}m")
    } else {
        "<1m".to_string()
    }
}

pub fn bar(fraction: f64, width: usize, style: Style) -> String {
    let safe = if fraction.is_finite() { fraction } else { 0.0 };
    let clamped = safe.clamp(0.0, 1.0);
    let filled = (clamped * width as f64).round() as usize;
    let glyphs = format!(
        "{}{}",
        "█".repeat(filled.min(width)),
        "░".repeat(width.saturating_sub(filled))
    );
    if clamped > 0.5 {
        style.green(glyphs)
    } else if clamped > 0.2 {
        style.yellow(glyphs)
    } else {
        style.red(glyphs)
    }
}

fn truncate_chars(text: &str, max: usize, keep: usize) -> String {
    if text.chars().count() > max {
        let mut out: String = text.chars().take(keep).collect();
        out.push('…');
        out
    } else {
        text.to_string()
    }
}

fn percent(fraction: Option<f64>, style: Style) -> String {
    match fraction {
        Some(fraction) => format!("{:>4.0}%", fraction * 100.0),
        None => style.dim("   n/a"),
    }
}

pub fn render_snapshot(
    snapshot: &Snapshot,
    show_models: bool,
    disabled: bool,
    style: Style,
) -> String {
    let mut lines = Vec::new();
    let plan = snapshot
        .plan_type
        .as_deref()
        .map(|plan| style.dim(format!(" ({plan})")))
        .unwrap_or_default();
    let disabled_tag = if disabled {
        style.dim(" [disabled]")
    } else {
        String::new()
    };
    lines.push(format!(
        "{}{}{}",
        style.bold(&snapshot.email),
        disabled_tag,
        plan
    ));

    if let Some(credits) = &snapshot.prompt_credits {
        lines.push(format!(
            "  {:<34} {} {}/{}",
            "Prompt credits",
            bar(credits.remaining_percentage, 20, style),
            credits.available,
            credits.monthly
        ));
    }

    if let Some(groups) = snapshot
        .quota_groups
        .as_deref()
        .filter(|groups| !groups.is_empty())
    {
        for group in groups {
            lines.push(format!(
                "\n  {}",
                style.bold(style.cyan(&group.display_name))
            ));
            for bucket in &group.buckets {
                let name = truncate_chars(&bucket.display_name, 30, 29);
                if bucket.disabled {
                    lines.push(format!(
                        "    {:<32} {} {}",
                        name,
                        style.dim("─".repeat(20)),
                        style.dim("paused")
                    ));
                    continue;
                }
                let gauge = match bucket.remaining_fraction {
                    Some(fraction) => bar(fraction, 20, style),
                    None => style.dim("─".repeat(20)),
                };
                let reset =
                    reset_label(bucket.remaining_fraction, bucket.time_until_reset_ms, style);
                let flag = if bucket
                    .remaining_fraction
                    .is_some_and(|fraction| fraction <= 0.0)
                {
                    style.red(" EXHAUSTED")
                } else {
                    String::new()
                };
                lines.push(format!(
                    "    {:<32} {} {}  {}{}",
                    name,
                    gauge,
                    percent(bucket.remaining_fraction, style),
                    reset,
                    flag
                ));
            }
            if let Some(description) = &group.description {
                lines.push(style.dim(format!("    {description}")));
            }
        }

        let standalone: Vec<_> = snapshot
            .models
            .iter()
            .filter(|model| model.group_name.is_none())
            .collect();
        if !standalone.is_empty() && !show_models {
            lines.push(style.bold("\n  Additional Models:"));
            for model in standalone {
                lines.push(render_model_line(model, "    ", 32, style));
            }
        }
        if show_models && !snapshot.models.is_empty() {
            lines.push(style.bold("\n  Models:"));
            for model in &snapshot.models {
                lines.push(render_model_line(model, "    ", 32, style));
            }
        }
        return lines.join("\n");
    }

    if snapshot.models.is_empty() {
        lines.push(style.dim("  no models with quota info"));
        return lines.join("\n");
    }

    for model in &snapshot.models {
        lines.push(render_model_line(model, "  ", 34, style));
    }
    lines.join("\n")
}

fn render_model_line(
    model: &crate::usage::ModelQuota,
    indent: &str,
    width: usize,
    style: Style,
) -> String {
    let name = truncate_chars(&model.label, width, width.saturating_sub(1));
    let gauge = match model.remaining_percentage {
        Some(fraction) => bar(fraction, 20, style),
        None => style.dim("─".repeat(20)),
    };
    let reset = reset_label(model.remaining_percentage, model.time_until_reset_ms, style);
    let flag = if model.is_exhausted {
        style.red(" EXHAUSTED")
    } else {
        String::new()
    };
    format!(
        "{indent}{:<width$} {} {}  {}{}",
        name,
        gauge,
        percent(model.remaining_percentage, style),
        reset,
        flag
    )
}
