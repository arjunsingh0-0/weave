//! Bounded subprocess helpers. Desktop tools (`pactl`, `kscreen-doctor`, `tailscale`, ...) can
//! block forever when their server is going away (e.g. during logout), so never run them unbounded.
use std::io;
use std::process::Output;
use std::time::Duration;
use tokio::process::Command;

/// Runs `program args...`, killing it and returning `TimedOut` if it exceeds `limit`.
pub async fn output_timeout(program: &str, args: &[&str], limit: Duration) -> io::Result<Output> {
    let fut = Command::new(program).args(args).kill_on_drop(true).output();
    tokio::time::timeout(limit, fut).await.unwrap_or_else(|_| {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{program} did not finish within {limit:?}"),
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hung_process_is_bounded() {
        let started = std::time::Instant::now();
        let res = output_timeout("sleep", &["30"], Duration::from_millis(100)).await;
        assert_eq!(res.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
