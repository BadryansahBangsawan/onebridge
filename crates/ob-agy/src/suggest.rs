//! "Did you mean?" suggestions (Levenshtein) and the command alias table.

use std::collections::HashMap;

pub fn command_aliases() -> HashMap<&'static str, &'static str> {
    [
        ("save", "adopt"),
        ("capture", "adopt"),
        ("claim", "adopt"),
        ("add-current", "adopt"),
        ("add", "login"),
        ("signin", "login"),
        ("sign-in", "login"),
        ("auth", "login"),
        ("ls", "list"),
        ("show", "list"),
        ("all", "list"),
        ("switch", "use"),
        ("select", "use"),
        ("set", "use"),
        ("checkout", "use"),
        ("start", "run"),
        ("exec", "run"),
        ("launch", "run"),
        ("quota", "usage"),
        ("credits", "usage"),
        ("limits", "usage"),
        ("check-quota", "usage"),
        ("upgrade", "update"),
        ("sync-models", "update"),
        ("info", "status"),
        ("st", "status"),
        ("whoami", "whoami"),
        ("current", "status"),
        ("rename", "label"),
        ("tag", "label"),
        ("alias", "label"),
        ("name", "label"),
        ("rm", "remove"),
        ("delete", "remove"),
        ("del", "remove"),
        ("unlink", "remove"),
        ("purge", "remove"),
        ("check", "doctor"),
        ("health", "doctor"),
        ("diag", "doctor"),
        ("diagnose", "doctor"),
        ("statistics", "stats"),
        ("metrics", "stats"),
        ("plan", "stats"),
        ("plans", "stats"),
        ("spin", "spinner"),
        ("loading", "spinner"),
        ("best", "autorun"),
        ("pick", "autorun"),
        ("auto-use", "auto"),
        ("auto-run", "autorun"),
        ("run-auto", "autorun"),
    ]
    .into_iter()
    .collect()
}

pub fn command_aliases_owned() -> HashMap<String, String> {
    command_aliases()
        .into_iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

pub const ALL_COMMAND_NAMES: &[&str] = &[
    "enable",
    "disable",
    "refresh",
    "adopt",
    "save",
    "capture",
    "claim",
    "add-current",
    "login",
    "add",
    "signin",
    "sign-in",
    "auth",
    "list",
    "ls",
    "show",
    "all",
    "use",
    "switch",
    "select",
    "set",
    "checkout",
    "run",
    "start",
    "exec",
    "launch",
    "auto",
    "best",
    "pick",
    "auto-use",
    "autorun",
    "auto-run",
    "run-auto",
    "usage",
    "quota",
    "credits",
    "limits",
    "check-quota",
    "update",
    "upgrade",
    "sync-models",
    "status",
    "info",
    "st",
    "whoami",
    "current",
    "label",
    "rename",
    "tag",
    "alias",
    "name",
    "min",
    "remove",
    "rm",
    "delete",
    "del",
    "unlink",
    "purge",
    "doctor",
    "check",
    "health",
    "diag",
    "diagnose",
    "stats",
    "statistics",
    "metrics",
    "plan",
    "plans",
    "spinner",
    "spin",
    "loading",
    "version",
    "help",
];

pub fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, a_char) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, b_char) in b.iter().enumerate() {
            let cost = usize::from(!a_char.eq_ignore_ascii_case(b_char));
            current[j + 1] = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

pub fn find_best_match(input: &str, candidates: &[&str], max_distance: usize) -> Option<String> {
    if input.is_empty() || candidates.is_empty() {
        return None;
    }
    let lower_input = input.to_ascii_lowercase();
    let mut best: Option<&str> = None;
    let mut min_distance = usize::MAX;
    for candidate in candidates {
        let lower_candidate = candidate.to_ascii_lowercase();
        let distance = levenshtein(&lower_input, &lower_candidate);
        let allowed = max_distance.min(
            lower_input
                .chars()
                .count()
                .max(lower_candidate.chars().count())
                / 2,
        );
        if distance <= allowed && distance < min_distance {
            min_distance = distance;
            best = Some(candidate);
        }
    }
    best.map(str::to_string)
}

pub fn format_suggestion(_input: &str, best: Option<&str>) -> String {
    match best {
        None => String::new(),
        Some(best) => format!(" (did you mean \"{best}\"?)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_levenshtein_distance() {
        assert_eq!(levenshtein("status", "statuss"), 1);
        assert_eq!(levenshtein("login", "logn"), 1);
        assert_eq!(levenshtein("cat", "dog"), 3);
    }

    #[test]
    fn finds_the_closest_candidate() {
        assert_eq!(
            find_best_match("statuss", &["status", "list", "run"], 3).as_deref(),
            Some("status")
        );
        assert_eq!(
            find_best_match("personl", &["personal", "work"], 3).as_deref(),
            Some("personal")
        );
        assert_eq!(find_best_match("xyz123", &["status", "list"], 3), None);
    }

    #[test]
    fn aliases_map_to_primary_commands() {
        let aliases = command_aliases();
        assert_eq!(aliases.get("save").copied(), Some("adopt"));
        assert_eq!(aliases.get("add").copied(), Some("login"));
        assert_eq!(aliases.get("show").copied(), Some("list"));
        assert_eq!(aliases.get("select").copied(), Some("use"));
        assert_eq!(aliases.get("exec").copied(), Some("run"));
        assert_eq!(aliases.get("credits").copied(), Some("usage"));
        assert_eq!(aliases.get("upgrade").copied(), Some("update"));
        assert_eq!(aliases.get("info").copied(), Some("status"));
        assert_eq!(aliases.get("tag").copied(), Some("label"));
        assert_eq!(aliases.get("delete").copied(), Some("remove"));
        assert_eq!(aliases.get("check").copied(), Some("doctor"));
        assert_eq!(aliases.get("metrics").copied(), Some("stats"));
        assert_eq!(aliases.get("spin").copied(), Some("spinner"));
        assert_eq!(aliases.get("loading").copied(), Some("spinner"));
    }
}
