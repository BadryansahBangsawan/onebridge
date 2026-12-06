//! Aliases and legacy prefixes from the `aliases` table (PRD §5.6.2, §6.1).
//!
//! The table is data: `onebridge` pushes it in, the router reads it from a snapshot. A model
//! alias is accepted exactly like a canonical id and is never published a second time; a
//! prefix alias is one more entry in the legacy prefix table.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AliasKind {
    /// `gemini-auto` → `gemini/gemini-adapts-to-your-needs`.
    Model,
    /// `ag` → `antigravity`.
    Prefix,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alias {
    /// Exactly what a client sends: a whole model id for [`AliasKind::Model`], a prefix
    /// without the trailing `/` for [`AliasKind::Prefix`].
    pub from: String,
    /// `provider/model` for a model alias; a provider id for a prefix alias.
    pub to: String,
    pub kind: AliasKind,
}

/// The snapshots the request path reads. Prefix aliases are folded into the configurable
/// prefix table at swap time; model aliases are looked up by whole id.
#[derive(Clone, Debug, Default)]
pub(crate) struct Aliases {
    pub models: BTreeMap<String, String>,
    pub prefixes: BTreeMap<String, String>,
}
