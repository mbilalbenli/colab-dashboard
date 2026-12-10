//! Shared helpers for unit tests.
//!
//! Port allocation: tests that need a *specific* port to be free later (e.g.
//! `reconcile_servers` hot-rebind tests, or "dead upstream" tests) must not
//! obtain it by binding `127.0.0.1:0` and dropping the listener. That port lies
//! in the kernel's ephemeral range (`ip_local_port_range`, usually
//! 32768-60999), so any concurrently running test that binds `:0` or opens an
//! outbound connection (reqwest) can be handed the very same port before the
//! test re-binds it, producing sporadic `AddrInUse` failures or a "dead" port
//! that is suddenly alive.
//!
//! `unique_free_port()` instead hands out ports from below the ephemeral range,
//! each port at most once per test process, after probing that nothing on the
//! host is listening on it.

use std::sync::atomic::{AtomicU32, Ordering};

const RANGE_START: u32 = 20_000;
const RANGE_LEN: u32 = 12_000; // 20000..32000, below the default ephemeral range

static NEXT_OFFSET: AtomicU32 = AtomicU32::new(u32::MAX);

fn next_candidate() -> u16 {
    // Seed lazily from the PID so concurrent test processes (e.g. lib + bin
    // test binaries) start from different offsets.
    let _ = NEXT_OFFSET.compare_exchange(
        u32::MAX,
        (std::process::id().wrapping_mul(7919)) % RANGE_LEN,
        Ordering::SeqCst,
        Ordering::SeqCst,
    );
    let off = NEXT_OFFSET.fetch_add(1, Ordering::SeqCst) % RANGE_LEN;
    (RANGE_START + off) as u16
}

/// Returns a localhost TCP port that is currently free, outside the kernel's
/// ephemeral range, and never returned twice within this test process.
pub fn unique_free_port() -> u16 {
    for _ in 0..RANGE_LEN {
        let port = next_candidate();
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free localhost port available for tests");
}

/// Returns `N` distinct ports from [`unique_free_port`].
pub fn unique_free_ports<const N: usize>() -> [u16; N] {
    std::array::from_fn(|_| unique_free_port())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_ports_are_distinct_and_outside_ephemeral_range() {
        let ports = unique_free_ports::<64>();
        let mut sorted = ports.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ports.len());
        assert!(ports.iter().all(|p| (20_000..32_000).contains(p)));
    }
}
