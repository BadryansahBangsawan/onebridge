#![allow(clippy::unwrap_used)]

use std::time::Duration;

use ob_router::forecast::{Sample, eta_exhausted};
use tokio::time::Instant;

#[test]
fn the_public_forecast_reports_a_draining_bucket() {
    let base = Instant::now();
    let samples = [
        Sample {
            at: base,
            remaining: 1.0,
        },
        Sample {
            at: base + Duration::from_secs(600),
            remaining: 0.5,
        },
    ];
    let eta = eta_exhausted(&samples, base + Duration::from_secs(600)).unwrap();
    // Half the bucket in 600 s leaves 600 s.
    assert_eq!(
        eta.duration_since(base + Duration::from_secs(600)),
        Duration::from_secs(600)
    );
}
