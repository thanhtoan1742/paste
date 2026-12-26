use axum::body::Body;
use http_body::Body as _;
use std::future::poll_fn;
use std::pin::Pin;
use std::time::Duration;

use crate::state::{Counted, Reservation};

/// Give up on a client that sends nothing for this long.
const IDLE: Duration = Duration::from_secs(20);
const TOTAL: Duration = Duration::from_secs(600);
/// How much of a rejected upload to read and throw away. Browsers and proxies
/// only show the error once the upload is finished; answering early gives
/// "connection reset" or "502 Bad Gateway" instead.
const DRAIN: usize = 128 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub enum ReadError {
    TooLarge,
    NoSpace,
    TimedOut,
    Aborted,
}

/// Read a request body of at most `max` bytes, reserving memory as it arrives.
pub async fn read(
    body: Body,
    content_length: Option<usize>,
    max: usize,
    reservation: Reservation,
    limit: usize,
) -> Result<Counted, ReadError> {
    tokio::time::timeout(TOTAL, read_inner(body, content_length, max, reservation, limit))
        .await
        .unwrap_or(Err(ReadError::TimedOut))
}

/// Read and discard, for requests that are rejected whatever they contain.
pub async fn discard(mut body: Body) {
    let _ = tokio::time::timeout(TOTAL, drain(&mut body, 0)).await;
}

async fn read_inner(
    mut body: Body,
    content_length: Option<usize>,
    max: usize,
    reservation: Reservation,
    limit: usize,
) -> Result<Counted, ReadError> {
    let expected = content_length.unwrap_or(0);
    if expected > max {
        drain(&mut body, 0).await?;
        return Err(ReadError::TooLarge);
    }
    let mut out = Counted { data: Vec::with_capacity(expected), reservation };
    while let Some(chunk) = next(&mut body).await? {
        let len = out.data.len() + chunk.len();
        let error = if len > max {
            ReadError::TooLarge
        } else if !out.reservation.grow(chunk.len(), limit) {
            ReadError::NoSpace
        } else {
            out.data.extend_from_slice(&chunk);
            continue;
        };
        drop(out);
        drop(chunk);
        drain(&mut body, len).await?;
        return Err(error);
    }
    Ok(out)
}

async fn drain(body: &mut Body, mut seen: usize) -> Result<(), ReadError> {
    while let Some(chunk) = next(body).await? {
        seen += chunk.len();
        if seen > DRAIN {
            break;
        }
    }
    Ok(())
}

async fn next(body: &mut Body) -> Result<Option<bytes::Bytes>, ReadError> {
    loop {
        let frame = poll_fn(|cx| Pin::new(&mut *body).poll_frame(cx));
        match tokio::time::timeout(IDLE, frame).await {
            Err(_) => return Err(ReadError::TimedOut),
            Ok(None) => return Ok(None),
            Ok(Some(Err(_))) => return Err(ReadError::Aborted),
            Ok(Some(Ok(frame))) => {
                if let Ok(data) = frame.into_data() {
                    return Ok(Some(data));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Budget;
    use std::sync::Arc;

    async fn go(len: usize, declared: Option<usize>, max: usize, limit: usize) -> (Result<usize, ReadError>, usize) {
        let budget = Arc::new(Budget::default());
        let r = read(Body::from(vec![1; len]), declared, max, Reservation::new(&budget), limit).await;
        let used = budget.used();
        (r.map(|c| c.data.len()), used)
    }

    #[tokio::test]
    async fn enforces_size_and_budget() {
        assert_eq!(go(10, Some(10), 10, 100).await, (Ok(10), 10));
        assert_eq!(go(10, None, 10, 100).await, (Ok(10), 10));
        assert_eq!(go(11, Some(11), 10, 100).await, (Err(ReadError::TooLarge), 0));
        assert_eq!(go(11, None, 10, 100).await, (Err(ReadError::TooLarge), 0));
        assert_eq!(go(10, Some(10), 10, 9).await, (Err(ReadError::NoSpace), 0));
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_on_a_silent_client() {
        struct Silent;
        impl http_body::Body for Silent {
            type Data = bytes::Bytes;
            type Error = std::convert::Infallible;
            fn poll_frame(
                self: Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<Option<Result<http_body::Frame<bytes::Bytes>, Self::Error>>> {
                std::task::Poll::Pending
            }
        }
        let r = read(Body::new(Silent), Some(5), 10, Reservation::new(&Arc::default()), 10).await;
        assert_eq!(r.map(|c| c.data.len()), Err(ReadError::TimedOut));
    }
}
