//! The stream handed to `ob-server`: starts at the commit event, holds the account slot,
//! and forwards a post-commit failure as the final item (PRD §5.8 step 8).

use std::{collections::VecDeque, pin::Pin, task::Poll};

use futures::Stream;
use ob_core::{AccountId, ChatError, ChatEvent, EventStream};
use tokio::sync::OwnedSemaphorePermit;

/// One routed answer. `stream` begins with `Start` and the first delta; everything the router
/// needed before that point (admission, failover) already happened.
pub struct Routed {
    pub provider: String,
    pub account: AccountId,
    pub model: String,
    /// Accounts tried for this request, the successful one included.
    pub attempts: usize,
    /// Milliseconds spent selecting and admitting accounts, summed over every attempt of the
    /// request (combo and `auto/*` steps included), permit waits included.
    pub select_ms: u64,
    /// The part of `select_ms` spent waiting in an account queue for a slot or the minimum
    /// gap, plus a pinned conversation's wait for its own account.
    pub queued_ms: u64,
    /// Milliseconds spent in attempts that failed before the commit point and moved on.
    pub failed_attempts_ms: u64,
    /// Milliseconds from the provider call to the commit event (first answer).
    pub upstream_ms: u64,
    /// Where the serving attempt's provider time went, in milliseconds after the provider
    /// call started: `call_ms` (the call returned its stream) plus the provider's own marks.
    pub stages: Vec<(&'static str, u64)>,
    /// System prompt applied to the serving attempt, `(prompt_id, version)` (PRD §5.16).
    pub prompt: Option<(String, i64)>,
    pub stream: EventStream,
}

impl std::fmt::Debug for Routed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Routed")
            .field("provider", &self.provider)
            .field("account", &self.account)
            .field("model", &self.model)
            .field("attempts", &self.attempts)
            .field("prompt", &self.prompt)
            .field("stream", &"<event stream>")
            .finish()
    }
}

pub(crate) fn committed(
    prefix: Vec<ChatEvent>,
    inner: EventStream,
    permit: OwnedSemaphorePermit,
) -> EventStream {
    Box::pin(CommittedStream {
        prefix: prefix.into(),
        inner,
        _permit: permit,
        done: false,
    })
}

struct CommittedStream {
    prefix: VecDeque<ChatEvent>,
    inner: EventStream,
    /// Released when the client drops the stream, which also drops `inner` and cancels the
    /// upstream request.
    _permit: OwnedSemaphorePermit,
    done: bool,
}

impl Stream for CommittedStream {
    type Item = Result<ChatEvent, ChatError>;

    fn poll_next(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if let Some(event) = this.prefix.pop_front() {
            return Poll::Ready(Some(Ok(event)));
        }
        if this.done {
            return Poll::Ready(None);
        }
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(event))) => {
                if matches!(event, ChatEvent::Done(_)) {
                    this.done = true;
                }
                Poll::Ready(Some(Ok(event)))
            }
            // After the commit point an upstream failure is forwarded once; the router never
            // switches accounts here.
            Poll::Ready(Some(Err(error))) => {
                this.done = true;
                Poll::Ready(Some(Err(error)))
            }
            Poll::Ready(None) => {
                this.done = true;
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}
