//! Small helpers without a better home.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;
use wmpcw_model::Date;

/// Today's date in the local time zone.
pub(crate) fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

/// Host name of an absolute `http(s)` address, lower-cased, without port or user info.
#[cfg(test)]
pub(crate) fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host_port.starts_with('[') {
        host_port.split_inclusive(']').next()?
    } else {
        host_port.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// A boxed future that may borrow from the caller.
pub(crate) type LocalBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Waits for the first of `pending` to finish, removes it and returns its output.
/// `None` when nothing is pending. Dropping the remaining futures cancels them.
pub(crate) async fn next_ready<T>(pending: &mut Vec<LocalBoxFuture<'_, T>>) -> Option<T> {
    if pending.is_empty() {
        return None;
    }
    poll_fn(|cx| {
        for i in 0..pending.len() {
            let Some(fut) = pending.get_mut(i) else { break };
            if let Poll::Ready(value) = fut.as_mut().poll(cx) {
                drop(pending.swap_remove(i));
                return Poll::Ready(Some(value));
            }
        }
        Poll::Pending
    })
    .await
}

/// Aborts the task when dropped (used so that aborting an outer task also stops the inner one).
pub(crate) struct AbortOnDrop<T>(pub tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(host_of("https://Geizhals.de/a?b=1").as_deref(), Some("geizhals.de"));
        assert_eq!(host_of("https://user@www.x.com:8443/p").as_deref(), Some("www.x.com"));
        assert_eq!(host_of("https://[::1]:80/").as_deref(), Some("[::1]"));
        assert_eq!(host_of("https://pricespy.co.uk").as_deref(), Some("pricespy.co.uk"));
        assert_eq!(host_of("https:///nothing"), None);
    }

    #[tokio::test]
    async fn next_ready_returns_in_completion_order() {
        let mut pending: Vec<LocalBoxFuture<'_, u32>> = vec![
            Box::pin(async {
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                1
            }),
            Box::pin(async { 2 }),
        ];
        assert_eq!(next_ready(&mut pending).await, Some(2));
        assert_eq!(next_ready(&mut pending).await, Some(1));
        assert_eq!(next_ready(&mut pending).await, None);
    }
}
