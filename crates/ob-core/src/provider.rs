//! The `Provider` trait: everything upstream-specific hides behind it (PRD §5.5).

use std::{pin::Pin, sync::Arc, time::Duration};

use async_trait::async_trait;
use futures::Stream;

use crate::{
    account::{Account, Quota},
    chat::{ChatEvent, ChatRequest},
    error::ChatError,
    login::{LoginAttempt, LoginStart, LoginState, NewCredential},
    model::Model,
    secret::Secret,
};

pub type EventStream = Pin<Box<dyn Stream<Item = Result<ChatEvent, ChatError>> + Send>>;

#[async_trait]
pub trait Provider: Send + Sync {
    /// `gemini`, `freepi`, `free`, `commandcode`, `antigravity`, or an
    /// `openai-compat` instance id.
    fn id(&self) -> &str;
    async fn models(&self, acc: &Account) -> Result<Vec<Model>, ChatError>;
    /// Every model this provider can serve before any account exists, for a provider whose
    /// catalog is public (Command Code's model list). `None` means an account is required,
    /// which keeps a provider with no accounts from publishing an empty fake catalog.
    fn static_catalog(&self) -> Option<Vec<Model>> {
        None
    }
    /// Always a stream; non-stream requests are collected by `ob-server`. Dropping the stream
    /// must cancel the upstream request.
    async fn chat(&self, acc: &Account, req: ChatRequest) -> Result<EventStream, ChatError>;
    async fn quota(&self, acc: &Account) -> Result<Quota, ChatError>;
    /// Every model this credential can reach, including models the account has not selected.
    /// `add_account` validates a pasted key with it and `probe_account` tests the credential;
    /// the default is the selected-model view.
    async fn catalog(&self, acc: &Account) -> Result<Vec<Model>, ChatError> {
        self.models(acc).await
    }
    /// Provider-scheduled maintenance for one account, such as a FreePi ad impression. The
    /// scheduler calls it every ten minutes for accounts used in the last thirty (PRD §5.10).
    /// Returns whether the provider did work.
    async fn scheduled_account_task(&self, _acc: &Account) -> bool {
        false
    }

    /// Rotates an account's credential now (Gemini cookie rotation). The default refuses:
    /// only a provider whose credential can be refreshed has a manual rotate action.
    async fn rotate_credential(&self, _acc: &Account) -> Result<(), ChatError> {
        Err(ChatError::new(
            crate::Kind::Unsupported,
            "this provider cannot rotate its credential",
        )
        .with_code("unsupported"))
    }

    /// The accounts the server routes for this provider, sent after every account change
    /// (add, pause, resume, delete, import) and at start. A provider that keeps per-account
    /// background work, such as Gemini cookie rotation, drops every account not in `live`, so
    /// a paused, disabled or deleted account is never touched again.
    fn retain_accounts(&self, _live: &[Account]) {}

    /// Applies dashboard provider settings that do not rebuild the router (for example
    /// FreePi `auto_ad` or the free-lane probe toggle), so they take effect without a restart.
    fn apply_settings(&self, _settings: &serde_json::Value) {}

    /// Proves a pasted credential is accepted upstream without spending a completion.
    /// The default treats `catalog` as proof; a provider whose catalog needs no key
    /// (Command Code) overrides it.
    async fn check_credential(&self, _acc: &Account) -> Result<(), ChatError> {
        Ok(())
    }

    /// The credential to store after `models` verified `acc` when the provider's own copy
    /// changed during verification (Gemini absorbs rotated cookies from `/app`). Called once
    /// per verification, also when it failed, so a provider may drop the temporary state it
    /// kept for `acc`. `None` stores the credential as it was submitted.
    fn verified_secret(&self, _acc: &Account) -> Option<Secret> {
        None
    }

    /// Whether `acc` is allowed to serve `model` (for example Command Code's per-account
    /// model allowlist). Providers without per-account allowlists accept every model.
    fn account_supports_model(&self, _acc: &Account, _model: &str) -> bool {
        true
    }

    /// Effective routing priority for `acc` under `Strategy::Priority`. Defaults to
    /// `acc.priority`; providers with plan presets derive priority when `acc.priority == 0`.
    fn account_priority(&self, acc: &Account) -> i32 {
        acc.priority
    }

    /// The secret a re-login stores on an existing account. The default is the new
    /// credential; a provider whose stored secret carries more than the key (Command Code's
    /// JSON with models, aliases and plan) swaps only the key and keeps the rest.
    fn relogin_secret(&self, _old: &crate::Secret, new: &crate::Secret) -> crate::Secret {
        new.clone()
    }

    fn responder(&self) -> Option<&dyn Responder> {
        None
    }
    fn media(&self) -> Option<&dyn MediaMaker> {
        None
    }
    fn login(&self) -> Option<&dyn Loginer> {
        None
    }
    fn jobs(&self) -> Vec<JobSpec> {
        vec![]
    }
    /// Providers without accounts (the free lane) return the one account they serve with.
    fn shared_account(&self) -> Option<Account> {
        None
    }
}

/// Native Responses API (gemini). Still routed: admission, failover and logging apply.
#[async_trait]
pub trait Responder: Send + Sync {
    async fn respond(
        &self,
        acc: &Account,
        req: ChatRequest,
        responses_fields: serde_json::Value,
    ) -> Result<EventStream, ChatError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
}

#[derive(Clone, Debug)]
pub struct MediaOutput {
    pub mime: String,
    pub bytes: bytes::Bytes,
}

#[async_trait]
pub trait MediaMaker: Send + Sync {
    async fn generate(
        &self,
        acc: &Account,
        kind: MediaKind,
        prompt: &str,
        options: serde_json::Value,
    ) -> Result<Vec<MediaOutput>, ChatError>;
}

#[async_trait]
pub trait Loginer: Send + Sync {
    /// True when the flow opens a window on this host (Gemini, Antigravity). The server
    /// refuses it when the dashboard is remote or the host has no display (PRD §5.6.3).
    fn opens_browser(&self) -> bool {
        false
    }
    async fn start(&self, req: LoginStart) -> Result<LoginAttempt, ChatError>;
    /// True when a browser flow can also finish from a browser on another machine: the
    /// dashboard shows the consent link and the operator pastes back where it landed.
    fn signs_in_remotely(&self) -> bool {
        false
    }
    /// Starts the paste-back variant of a browser flow ([`LoginFlow::Redirect`]).
    async fn start_remote(&self, _req: LoginStart) -> Result<LoginAttempt, ChatError> {
        Err(ChatError::new(
            crate::error::Kind::Unsupported,
            "this provider cannot sign in from another browser",
        )
        .with_code("unsupported"))
    }
    /// Finishes a [`LoginFlow::Redirect`] attempt with the address the browser landed on.
    async fn complete(&self, _attempt_id: &str, _pasted: &str) -> Result<(), ChatError> {
        Err(ChatError::new(
            crate::error::Kind::Unsupported,
            "this login does not take a pasted address",
        )
        .with_code("unsupported"))
    }
    async fn poll(&self, attempt_id: &str) -> LoginState;
    async fn cancel(&self, attempt_id: &str);
    /// Verify a credential from this machine's egress before it is saved (bbserver import).
    async fn verify(&self, cred: &NewCredential, proxy_url: Option<&str>) -> Result<(), ChatError>;
}

/// A background job a provider asks the scheduler to run (cookie rotation, ad reports, …).
#[async_trait]
pub trait Job: Send + Sync {
    async fn run(&self) -> Result<(), ChatError>;
}

#[derive(Clone)]
pub struct JobSpec {
    pub name: &'static str,
    pub every: Duration,
    /// Hard limit for one run; the scheduler cancels a run that exceeds it.
    pub timeout: Duration,
    pub job: Arc<dyn Job>,
}
