//! Pace Drive requests and retry throttled reads without repeating writes.
//! Reece Kalmar
//! Last modified: December 4 2026
use anyhow::{Result, bail};
use reqwest::blocking::{RequestBuilder, Response};
use std::{
    cell::Cell,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Parse delay seconds or a GMT HTTP date without relying on the process timezone.
fn retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let (_, date) = value.split_once(", ")?;
    let [day, month, year, clock, "GMT"]: [&str; 5] =
        date.split(' ').collect::<Vec<_>>().try_into().ok()?
    else {
        return None;
    };
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|&m| m == month)?
        + 1;
    let year = year
        .parse::<i64>()
        .ok()
        .filter(|y| (1970..=9999).contains(y))?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let months = [
        31,
        28 + i64::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let day = day
        .parse::<i64>()
        .ok()
        .filter(|d| (1..=months[month - 1]).contains(d))?;
    let [h, m, s]: [&str; 3] = clock.split(':').collect::<Vec<_>>().try_into().ok()?;
    let part = |v: &str, max| v.parse::<u64>().ok().filter(|n| *n <= max);
    let leaps = |y: i64| y / 4 - y / 100 + y / 400;
    let days = (year - 1970) * 365 + leaps(year - 1) - leaps(1969)
        + months[..month - 1].iter().sum::<i64>()
        + day
        - 1;
    let seconds = days as u64 * 86400 + part(h, 23)? * 3600 + part(m, 59)? * 60 + part(s, 59)?;
    Some(
        (UNIX_EPOCH + Duration::from_secs(seconds))
            .duration_since(now)
            .unwrap_or_default(),
    )
}

/// Shared deadline for every request in one process, including across scans.
#[derive(Default)]
pub(crate) struct Pace {
    /// Earliest allowed time for the next request.
    next: Cell<Option<Instant>>,
}
impl Pace {
    /// Space requests, honor throttling across siblings, and replay only reads.
    pub(crate) fn send(&self, request: RequestBuilder, read: bool) -> Result<Response> {
        let mut original = Some(request);
        for attempt in 0..=2 {
            if let Some(next) = self.next.get() {
                let wait = next.saturating_duration_since(Instant::now());
                if wait > Duration::from_secs(10) {
                    bail!("Drive cooldown active; retry later");
                }
                std::thread::sleep(wait);
            }
            self.next
                .set(Some(Instant::now() + Duration::from_millis(25)));
            let req = if read {
                original
                    .as_ref()
                    .unwrap()
                    .try_clone()
                    .expect("read request has no stream")
            } else {
                original.take().unwrap()
            };
            let response = req.send()?;
            if !matches!(response.status().as_u16(), 429 | 503) {
                return Ok(response.error_for_status()?);
            }
            let jitter = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_millis()
                % 250;
            let hint = response
                .headers()
                .get("Retry-After")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| retry_after(v, SystemTime::now()));
            let delay = hint
                .map(|delay| delay.clamp(Duration::from_millis(25), Duration::from_secs(86400)))
                .unwrap_or_else(|| Duration::from_millis((1000 << attempt) + u64::from(jitter)));
            self.next.set(Some(Instant::now() + delay));
            if !read || attempt == 2 {
                return Ok(response.error_for_status()?);
            }
        }
        unreachable!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Treat an HTTP date as a deadline rather than falling back to a short retry.
    #[test]
    fn handles_http_date_deadlines() {
        let epoch = UNIX_EPOCH + Duration::from_secs(784111770);
        assert_eq!(
            retry_after("Sun, 06 Nov 1994 08:49:37 GMT", epoch),
            Some(Duration::from_secs(7))
        );
        assert_eq!(retry_after("7", epoch), Some(Duration::from_secs(7)));
        assert_eq!(retry_after("nonsense", epoch), None);
    }
    /// Bound repeated throttling and do not duplicate writes on ambiguous failures.
    #[test]
    fn caps_reads_and_never_replays_writes() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use tiny_http::{Header, Response as Reply, Server};
        for (read, count) in [(true, 3), (false, 1)] {
            let server = Server::http("127.0.0.1:0").unwrap();
            let url = format!("http://{}", server.server_addr());
            let sent = Arc::new(AtomicUsize::new(0));
            let seen = Arc::clone(&sent);
            std::thread::spawn(move || {
                for request in server.incoming_requests() {
                    seen.fetch_add(1, Ordering::SeqCst);
                    request
                        .respond(
                            Reply::empty(503)
                                .with_header(Header::from_bytes("Retry-After", "0").unwrap()),
                        )
                        .unwrap();
                }
            });
            let client = reqwest::blocking::Client::new();
            let request = if read {
                client.get(url)
            } else {
                client.post(url)
            };
            assert!(Pace::default().send(request, read).is_err());
            assert_eq!(sent.load(Ordering::SeqCst), count);
        }
    }
}
