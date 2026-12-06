//! Help text for the `agyp` CLI compatibility surface.

use std::collections::BTreeMap;

pub const HELP: &str = "agyp: profile manager for the Antigravity CLI

USAGE
  agyp <command> [target] [options]

  A target is an email, a list number, a label, or an email prefix.

COMMANDS
  adopt [label] [--email <address>]  Save current agy login as profile (aliases: save, capture, claim)
  login [label] [--email <address>]  Add a new account profile (aliases: add, signin, auth)
  list                            List saved profiles and active one (aliases: ls, show, all)
  disable <target>                Disable a profile and switch if it is active
  enable <target>                 Make a disabled profile available for use again
  refresh [target]                Force a credential refresh through `agy usage`
  use <target>                    Make a profile agy's active account (aliases: switch, select, set)
  run [target] [-- args]          Switch profile and launch agy CLI (aliases: start, exec, launch)
  auto                            Keep the active profile while it has capacity (aliases: auto-use)
  autorun [-- args]               Auto-select a usable profile and launch agy (aliases: best, pick, auto-run)
  usage [target]                  Show quota through the official `agy usage` (aliases: quota, credits, limits)
  update [--check]                Update agy CLI and check model lineup (aliases: upgrade, sync-models)
  status                          Show active profile and sync status (aliases: info, st, whoami)
  label <target> [name]           Set, update, or clear profile label (aliases: rename, tag, alias)
  min [percent]                   Show or set the auto-switch reserve (default 5%)
  remove <target>                 Delete a profile (aliases: rm, delete, del, unlink)
  doctor                          Check system health and diagnostics (aliases: check, health)
  stats                           Cached quota statistics across profiles (aliases: plan, statistics, metrics)
  spinner [seconds]               Show interactive loading spinner demo (aliases: spin, loading)

OPTIONS
  --all               usage: check every saved profile live
  --refresh           usage/auto: bypass the quota cache (active 1m, others 5m)
  --auto, --best      use/run: automatically pick a usable account
  --check             update: only report model changes, do not update agy
  --json              usage/list/status/stats: machine-readable output
  --label             adopt/login: a short name you can use as a target
  --email             adopt/login: the account address
  --clear             label: remove a profile's label
  --force             use/run/login/usage: proceed even if agy appears to be running
  -d, --default-browser login/run: use the normal browser instead of a Chrome guest window
  -h, --help          This text, or `agyp help <command>` for command-specific help
";

pub fn command_help() -> BTreeMap<&'static str, &'static str> {
    [
        ("disable", "agyp disable <target> [--force]\n  Keeps the account saved and excluded from selection.\n"),
        ("enable", "agyp enable <target>\n  Makes the saved account available to use, run, best, and stats again.\n"),
        ("refresh", "agyp refresh [target] [--force]\n  Runs the official 'agy usage' command for the target so agy refreshes its\n  credential if needed, then saves the rotated token.\n"),
        ("adopt", "agyp adopt - Save current agy sign-in as a profile\n\nUSAGE\n  agyp adopt [label] [--email <address>]\n"),
        ("login", "agyp login - Add a new account profile\n\nUSAGE\n  agyp login [label] [--email <address>] [--force] [-d] [-- <agy args>]\n"),
        ("list", "agyp list - List all saved profiles\n\nUSAGE\n  agyp list [--json]\n"),
        ("use", "agyp use - Switch agy's active account profile\n\nUSAGE\n  agyp use <target> [--force]\n  agyp use best [--force]\n"),
        ("run", "agyp run - Switch profile and launch agy CLI\n\nUSAGE\n  agyp run [target] [--force] [-d] [-- <agy args>]\n"),
        ("auto", "agyp auto - Stay on the active profile while it has quota\n\nUSAGE\n  agyp auto [--refresh] [--force]\n"),
        ("autorun", "agyp autorun - Auto-select a usable profile and launch agy\n\nUSAGE\n  agyp best [--refresh] [--force] [-d] [-- <agy args>]\n"),
        ("usage", "agyp usage - View quota through the official agy command\n\nUSAGE\n  agyp usage [target] [--all] [--refresh] [--json]\n"),
        ("update", "agyp update - Update agy CLI and check model lineup changes\n\nUSAGE\n  agyp update [--check] [--force]\n"),
        ("status", "agyp status - Show active profile and sync status\n\nUSAGE\n  agyp status [--json]\n"),
        ("label", "agyp label - Set, rename, or clear a profile's label\n\nUSAGE\n  agyp label <target> [new-label] [--clear]\n  agyp rename <target> <new-label>\n"),
        ("remove", "agyp remove - Delete a profile and its stored credentials\n\nUSAGE\n  agyp remove <target>\n"),
        ("min", "agyp min - Show or set the auto-switch reserve\n\nUSAGE\n  agyp min\n  agyp min 5\n  agyp min 10%\n"),
        ("doctor", "agyp doctor - Check system health and backend diagnostics\n\nUSAGE\n  agyp doctor\n"),
        ("stats", "agyp stats - View cached quota statistics\n\nUSAGE\n  agyp stats [--json] [--reset]\n"),
        ("spinner", "agyp spinner - Show interactive loading spinner demo\n\nUSAGE\n  agyp spinner [seconds]\n"),
    ]
    .into_iter()
    .collect()
}

/// Messages cycled by the spinner demo.
pub const SPINNER_TEXTS: &[&str] = &[
    "identifying account",
    "syncing current credential",
    "identifying new account",
    "loading profiles",
    "syncing credential",
    "syncing profile updates",
    "checking accounts",
    "checking model lineup",
    "identifying the signed-in account",
    "running health checks",
];

pub fn get_random_spinner_text(exclude: Option<&str>) -> &'static str {
    let pool: Vec<&'static str> = SPINNER_TEXTS
        .iter()
        .copied()
        .filter(|text| Some(*text) != exclude)
        .collect();
    if pool.is_empty() {
        return SPINNER_TEXTS.first().copied().unwrap_or("working...");
    }
    // A clock-derived index keeps the demo moving without a rand dependency.
    let seed = crate::clock::now_ms().unsigned_abs() as usize;
    pool[seed % pool.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_label_stats_and_spinner() {
        assert!(HELP.contains("label <target> [name]"));
        assert!(HELP.contains("spinner [seconds]"));
        let help = command_help();
        assert!(help["label"].contains("agyp label"));
        assert!(help["label"].contains("agyp rename"));
        assert!(help["stats"].contains("agyp stats"));
        assert!(help["spinner"].contains("agyp spinner"));
    }

    #[test]
    fn spinner_texts_cover_standard_messages() {
        for text in [
            "identifying account",
            "syncing current credential",
            "identifying new account",
            "loading profiles",
            "syncing credential",
            "syncing profile updates",
            "checking model lineup",
            "running health checks",
        ] {
            assert!(SPINNER_TEXTS.contains(&text));
        }
        assert!(SPINNER_TEXTS.len() >= 8);
        let chosen = get_random_spinner_text(Some("identifying account"));
        assert!(SPINNER_TEXTS.contains(&chosen));
        assert_ne!(chosen, "identifying account");
    }
}
