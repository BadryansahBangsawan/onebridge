//! Provider test kit (feature `testkit`): a contract suite every provider must pass, and a
//! fake upstream that replays recorded traffic.

use crate::{account::Account, error::ChatError, provider::Provider};

/// Runs the provider contract (PRD §5.5) against `provider` using `account`, which points at
/// a fake upstream. Panics with a clear message on the first broken rule.
pub async fn contract(provider: &dyn Provider, account: &Account) {
    let _ = (provider, account);
    todo!("ob-core piece: contract suite")
}

/// Marker so the error type is referenced from the test kit's public surface.
pub type TestResult = Result<(), ChatError>;
