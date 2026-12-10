//! Combo chains: one model id that is really an ordered list of models (PRD §5.6.2, §5.9).
//!
//! A combo is a virtual model. `combo:<name>` resolves to a chain; the request walks it until
//! one step commits. OFM's `src/combos.js` is the reference: `fallback` always starts at the
//! head, `round-robin` rotates the start and holds it for `stickiness` turns so prompt caching
//! is not defeated on every turn.

use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};

use crate::{policy::ErrorClass, runtime::lock};

/// How a combo picks its starting step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ComboMode {
    /// Always start at the head.
    #[default]
    Fallback,
    /// Start at the next step every `stickiness` turns.
    RoundRobin,
}

/// One user-defined chain. Steps are client-facing model ids, so aliases and legacy prefixes
/// inside a chain resolve exactly as they do on `/v1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Combo {
    pub name: String,
    pub mode: ComboMode,
    pub steps: Vec<String>,
    /// Turns one round-robin step serves before the start moves on. `0` is treated as `1`.
    pub stickiness: u32,
    /// Failure classes that let the walk continue on the next step (dashboard v3 A1). A class
    /// that is not listed returns its error to the client instead.
    pub step_over: Vec<ErrorClass>,
}

impl Combo {
    pub fn fallback(name: impl Into<String>, steps: Vec<String>) -> Self {
        Self {
            name: name.into(),
            mode: ComboMode::Fallback,
            steps,
            stickiness: 1,
            step_over: ErrorClass::STEPS.to_vec(),
        }
    }

    pub fn round_robin(name: impl Into<String>, steps: Vec<String>, stickiness: u32) -> Self {
        Self {
            name: name.into(),
            mode: ComboMode::RoundRobin,
            steps,
            stickiness: stickiness.max(1),
            step_over: ErrorClass::STEPS.to_vec(),
        }
    }
}

/// A validated chain: nested combos are flattened and cycles are dropped, so walking it is a
/// plain loop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComboChain {
    pub steps: Vec<String>,
}

impl ComboChain {
    /// Flatten every step of `combo`. A step naming another combo expands in place; a cycle
    /// contributes nothing (OFM `buildComboCatalog`).
    pub fn expand(combo: &Combo, combos: &[Combo]) -> Self {
        let mut steps = Vec::new();
        expand_into(&combo.steps, combos, &mut HashSet::new(), 0, &mut steps);
        Self { steps }
    }
}

fn expand_into(
    ids: &[String],
    combos: &[Combo],
    branch: &mut HashSet<String>,
    depth: usize,
    out: &mut Vec<String>,
) {
    if depth >= 8 {
        return;
    }
    for id in ids {
        let nested = id
            .strip_prefix("combo:")
            .and_then(|name| combos.iter().find(|combo| combo.name == name));
        match nested {
            Some(combo) if !branch.contains(&combo.name) => {
                branch.insert(combo.name.clone());
                expand_into(&combo.steps, combos, branch, depth + 1, out);
                branch.remove(&combo.name);
            }
            Some(_) => {}
            None => out.push(id.clone()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Rotation {
    index: usize,
    used: u32,
}

/// Round-robin cursors, keyed by combo name. In memory on purpose: a restart only changes the
/// starting step.
pub(crate) struct Rotations {
    inner: Mutex<HashMap<String, Rotation>>,
}

impl Default for Rotations {
    fn default() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
        }
    }
}

impl Rotations {
    /// Take over another router's cursors (a rebuild keeps each combo's position).
    pub(crate) fn copy_from(&self, other: &Rotations) {
        let cursors = lock(&other.inner).clone();
        *lock(&self.inner) = cursors;
    }

    /// The chain in the order this request walks it, consuming one turn.
    pub(crate) fn order(&self, combo: &Combo, chain: &ComboChain) -> Vec<String> {
        if combo.mode != ComboMode::RoundRobin || chain.steps.len() <= 1 {
            return chain.steps.clone();
        }
        let total = chain.steps.len();
        let limit = combo.stickiness.max(1);
        let mut rotations = lock(&self.inner);
        let cursor = rotations
            .get(&combo.name)
            .copied()
            .unwrap_or(Rotation { index: 0, used: 0 });
        let index = cursor.index.min(total - 1);
        let ordered: Vec<String> = chain.steps[index..]
            .iter()
            .chain(chain.steps[..index].iter())
            .cloned()
            .collect();
        let used = cursor.used + 1;
        let next = if used >= limit {
            Rotation {
                index: (index + 1) % total,
                used: 0,
            }
        } else {
            Rotation { index, used }
        };
        rotations.insert(combo.name.clone(), next);
        ordered
    }
}

/// Shared, atomically swapped combo list. `Router::set_combos` replaces it.
pub(crate) type ComboSet = Vec<Combo>;
