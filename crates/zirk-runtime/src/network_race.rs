//! Concurrent connection attempts to the addresses of one host, after
//! RFC 8305: families alternate, a new attempt starts after a short delay or
//! a failure, and the first established connection wins. Dropping the race
//! closes every other attempt.

use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;

/// The delay RFC 8305 recommends between attempts.
pub(crate) const ATTEMPT_DELAY: Duration = Duration::from_millis(250);
pub(crate) const MAX_ATTEMPTS: usize = 8;

/// Alternates address families, keeping the resolver's order within each and
/// starting with the family it listed first.
pub(crate) fn interleave(candidates: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let Some(first_is_v4) = candidates.first().map(SocketAddr::is_ipv4) else {
        return candidates;
    };
    let (first, second): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .partition(|address| address.is_ipv4() == first_is_v4);
    let mut first = first.into_iter();
    let mut second = second.into_iter();
    let mut ordered = Vec::new();
    loop {
        let pair = (first.next(), second.next());
        if pair.0.is_none() && pair.1.is_none() {
            return ordered;
        }
        ordered.extend(pair.0);
        ordered.extend(pair.1);
    }
}

/// Runs `connect` over `candidates`. `authorize` is asked immediately before
/// each attempt, and a refusal ends the race without contacting that address.
pub(crate) async fn race<T, E, A, C, Fut>(
    candidates: Vec<SocketAddr>,
    delay: Duration,
    mut authorize: A,
    connect: C,
) -> Result<T, Option<E>>
where
    A: FnMut(SocketAddr) -> Result<(), E>,
    C: Fn(SocketAddr) -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let mut waiting = interleave(candidates).into_iter().take(MAX_ATTEMPTS);
    let mut running = FuturesUnordered::new();
    let mut last = None;
    loop {
        if let Some(candidate) = waiting.next() {
            authorize(candidate).map_err(Some)?;
            running.push(connect(candidate));
        } else if running.is_empty() {
            return Err(last);
        }
        let outcome = if waiting.len() == 0 {
            running.next().await
        } else {
            tokio::select! {
                outcome = running.next() => outcome,
                () = tokio::time::sleep(delay) => None,
            }
        };
        match outcome {
            Some(Ok(connected)) => return Ok(connected),
            Some(Err(error)) => last = Some(error),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn address(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<String>>>);

    impl Log {
        fn push(&self, entry: String) {
            self.0.lock().unwrap().push(entry);
        }
        fn entries(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    struct Cancelled(Log, SocketAddr);

    impl Drop for Cancelled {
        fn drop(&mut self) {
            self.0.push(format!("closed {}", self.1));
        }
    }

    #[test]
    fn families_alternate_starting_with_the_first() {
        let ordered = interleave(
            ["[::1]:1", "[::2]:1", "[::3]:1", "1.0.0.1:1", "1.0.0.2:1"]
                .map(address)
                .to_vec(),
        );
        assert_eq!(
            ordered,
            ["[::1]:1", "1.0.0.1:1", "[::2]:1", "1.0.0.2:1", "[::3]:1"]
                .map(address)
                .to_vec()
        );
    }

    #[test]
    fn a_silent_address_does_not_delay_the_next_and_is_cancelled() {
        let log = Log::default();
        let attempts = log.clone();
        let started = std::time::Instant::now();
        let winner = block_on(race(
            vec![address("[2001:db8::1]:443"), address("192.0.2.1:443")],
            Duration::from_millis(50),
            |_| Ok::<_, &str>(()),
            move |candidate| {
                let log = attempts.clone();
                async move {
                    if candidate.is_ipv6() {
                        let _closed = Cancelled(log, candidate);
                        std::future::pending::<()>().await;
                    }
                    Ok::<_, &str>(candidate)
                }
            },
        ));
        assert_eq!(winner, Ok(address("192.0.2.1:443")));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(log.entries(), vec!["closed [2001:db8::1]:443".to_owned()]);
    }

    #[test]
    fn a_refused_address_is_never_contacted() {
        let log = Log::default();
        let attempts = log.clone();
        let outcome = block_on(race(
            vec![address("192.0.2.1:1"), address("192.0.2.2:1")],
            Duration::from_millis(10),
            |candidate| {
                (candidate != address("192.0.2.2:1"))
                    .then_some(())
                    .ok_or("refused")
            },
            move |candidate| {
                attempts.push(format!("contacted {candidate}"));
                std::future::pending::<Result<(), &str>>()
            },
        ));
        assert_eq!(outcome, Err(Some("refused")));
        assert_eq!(log.entries(), vec!["contacted 192.0.2.1:1".to_owned()]);
    }

    #[test]
    fn a_failure_starts_the_next_attempt_and_attempts_are_bounded() {
        let log = Log::default();
        let attempts = log.clone();
        let candidates = (1..=20)
            .map(|host| address(&format!("192.0.2.{host}:1")))
            .collect();
        let outcome = block_on(race(
            candidates,
            Duration::from_secs(60),
            |_| Ok(()),
            move |candidate| {
                attempts.push(candidate.to_string());
                async { Err::<(), _>("unreachable") }
            },
        ));
        assert_eq!(outcome, Err(Some("unreachable")));
        assert_eq!(log.entries().len(), MAX_ATTEMPTS);
    }
}
