//! The requests to stop that one session sends.
//!
//! Postgres stops whatever runs when such a request arrives, so the next statement has to wait
//! until none is on its way any more. The session decides what to do when nobody can tell.

use super::{
    connect::{CONNECT_TIMEOUT, Canceller, Line, Sent},
    event::PgFail,
};
use std::{
    pin::pin,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, timeout_at},
};

/// How long Postgres has to confirm a request before nobody waits for that any more. Something
/// between could have swallowed it.
const CONFIRM_WITHIN: Duration = Duration::from_secs(120);

/// A server that is frozen finds all of them when it goes on.
const MOST_UNCONFIRMED: usize = 5;

#[derive(Clone, Copy, Default)]
struct Count {
    /// Those that began less than `CONNECT_TIMEOUT` ago.
    under_way: usize,
    /// Those that were sent, but Postgres did not confirm them within that time.
    unconfirmed: usize,
    /// Whether one was sent that nobody will ever confirm, because its connection broke off or
    /// `CONFIRM_WITHIN` is over.
    lost: bool,
}

impl Count {
    fn doubt(&self) -> Option<Doubt> {
        match self {
            Count { unconfirmed: 1.., .. } => Some(Doubt::ForNow),
            Count { lost: true, .. } => Some(Doubt::ForEver),
            _ => None,
        }
    }
}

/// Why a request that was sent earlier could still stop what runs next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doubt {
    /// Postgres may still confirm that it has arrived.
    ForNow,
    ForEver,
}

/// Counts as under way until it is dropped.
pub struct Request(Arc<watch::Sender<Count>>);

impl Drop for Request {
    fn drop(&mut self) {
        self.0.send_modify(|count| count.under_way -= 1);
    }
}

/// How a request ended, or nothing while it is under way.
type Answer = watch::Receiver<Option<Result<(), PgFail>>>;

pub struct Requests {
    canceller: Arc<Canceller>,
    line: Line,
    count: Arc<watch::Sender<Count>>,
    latest: Mutex<Option<Answer>>,
}

impl Requests {
    pub fn new(canceller: Canceller, line: Line) -> Requests {
        Requests {
            canceller: Arc::new(canceller),
            line,
            count: Arc::default(),
            latest: Mutex::default(),
        }
    }

    /// Counts a request before it is sent. Nothing else goes to Postgres from here on.
    pub fn begin(&self) -> Request {
        self.count.send_modify(|count| count.under_way += 1);
        Request(self.count.clone())
    }

    /// Sends a request, which goes on when nobody waits for its answer. When another one is under
    /// way, its answer counts for both, so that they do not wait one after the other.
    ///
    /// Must be called inside a Tokio runtime.
    pub fn send(&self, request: Request) -> impl Future<Output = Result<(), PgFail>> + use<> {
        let mut latest = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
        let open = latest.as_ref().filter(|answer| answer.borrow().is_none());
        let mut answer = open.cloned().unwrap_or_else(|| {
            let (tell, answer) = watch::channel(None);
            let (canceller, line) = (self.canceller.clone(), self.line.clone());
            tokio::spawn(async move {
                let (send, late) = (canceller.send(), canceller.late());
                follow(send, late, line.closed(), request, tell).await;
            });
            answer
        });
        *latest = Some(answer.clone());
        async move {
            let answer = answer.wait_for(Option::is_some).await;
            answer.ok().and_then(|answer| answer.clone()).unwrap_or(Ok(()))
        }
    }

    pub fn are_under_way(&self) -> bool {
        self.count.borrow().under_way > 0
    }

    /// Waits until none is under way, which takes no longer than `CONNECT_TIMEOUT`.
    pub async fn settled(&self) {
        // Most of the time there is none, and then this costs nothing.
        if self.are_under_way() {
            let _ = self.count.subscribe().wait_for(|count| count.under_way == 0).await;
        }
    }

    pub fn doubt(&self) -> Option<Doubt> {
        self.count.borrow().doubt()
    }
}

/// Sends a request, and counts it for as long as it can stop something. `closed` ends when the
/// connection has closed on which something could run.
async fn follow(
    send: impl Future<Output = Result<Sent, PgFail>>,
    late: PgFail,
    closed: impl Future<Output = ()>,
    request: Request,
    tell: watch::Sender<Option<Result<(), PgFail>>>,
) {
    let count = request.0.clone();
    let end = |answer| {
        drop(request);
        tell.send_replace(Some(answer));
    };
    if count.borrow().unconfirmed >= MOST_UNCONFIRMED {
        return end(Err(late));
    }
    let began = Instant::now();
    let until = began + CONNECT_TIMEOUT;
    let mut sent = match timeout_at(until, send).await {
        Ok(Ok(sent)) => sent,
        // Nothing was sent, so nothing can arrive.
        Ok(Err(fail)) => return end(Err(fail)),
        Err(_) => return end(Err(late)),
    };
    let mut closed = pin!(closed);
    let in_time = tokio::select! {
        ended = timeout_at(until, &mut sent) => ended,
        () = &mut closed => return end(Ok(())),
    };
    if let Ok(ended) = in_time {
        count.send_modify(|count| count.lost |= ended.is_err());
        return end(Ok(()));
    }
    count.send_modify(|count| count.unconfirmed += 1);
    end(Err(late));
    let is_confirmed = tokio::select! {
        ended = timeout_at(began + CONFIRM_WITHIN, sent) => matches!(ended, Ok(Ok(()))),
        () = closed => true,
    };
    count.send_modify(|count| {
        count.unconfirmed -= 1;
        count.lost |= !is_confirmed;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg::event::FailKind;
    use std::{
        future::{pending, ready},
        io,
    };
    use tokio::time::sleep;

    /// Follows a request that is sent after `send` seconds and ends so many seconds later. Returns
    /// whether it is under way, and what is in doubt, at some times after its beginning.
    async fn doubts(
        send: u64,
        after: u64,
        ended: io::Result<()>,
        times: &[u64],
    ) -> Vec<(bool, Option<Doubt>)> {
        let count = Arc::<watch::Sender<Count>>::default();
        count.send_modify(|count| count.under_way += 1);
        let request = Request(count.clone());
        let work = async move {
            sleep(Duration::from_secs(send)).await;
            let sent: Sent = Box::pin(async move {
                sleep(Duration::from_secs(after)).await;
                ended
            });
            Ok(sent)
        };
        let late = PgFail::new(FailKind::Connection, "late");
        tokio::spawn(follow(work, late, pending(), request, watch::channel(None).0));
        let (began, mut found) = (Instant::now(), Vec::new());
        for time in times {
            tokio::time::sleep_until(began + Duration::from_secs(*time)).await;
            let now = *count.borrow();
            found.push((now.under_way > 0, now.doubt()));
        }
        found
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_is_in_doubt_until_it_is_confirmed() {
        let (for_now, for_ever) = (Some(Doubt::ForNow), Some(Doubt::ForEver));
        let broken = || Err(io::ErrorKind::TimedOut.into());
        let under_way = (true, None);
        let confirmed = doubts(1, 2, Ok(()), &[2, 4]).await;
        assert_eq!(confirmed, [under_way, (false, None)]);
        let late = doubts(1, 60, Ok(()), &[9, 11, 60, 62]).await;
        assert_eq!(late, [under_way, (false, for_now), (false, for_now), (false, None)]);
        // It was never sent.
        let silent = doubts(20, 0, Ok(()), &[9, 11, 30]).await;
        assert_eq!(silent, [under_way, (false, None), (false, None)]);
        // Nobody will confirm it any more.
        assert_eq!(doubts(1, 2, broken(), &[2, 4]).await, [under_way, (false, for_ever)]);
        let late = doubts(1, 60, broken(), &[11, 62]).await;
        assert_eq!(late, [(false, for_now), (false, for_ever)]);
        // Nobody will ever say what became of it.
        let silent = doubts(1, 600, Ok(()), &[119, 121, 602]).await;
        assert_eq!(silent, [(false, for_now), (false, for_ever), (false, for_ever)]);
    }

    /// Then nothing is left to stop, and nobody waits any longer for the server of the request.
    #[tokio::test(start_paused = true)]
    async fn the_end_of_the_connection_ends_every_doubt() {
        for closes in [5, 15] {
            let count = Arc::<watch::Sender<Count>>::default();
            count.send_modify(|count| count.under_way += 1);
            let request = Request(count.clone());
            let sent: Sent = Box::pin(pending());
            let late = PgFail::new(FailKind::Connection, "late");
            let closed = sleep(Duration::from_secs(closes));
            follow(ready(Ok(sent)), late, closed, request, watch::channel(None).0).await;
            let now = *count.borrow();
            assert_eq!((now.under_way, now.unconfirmed, now.doubt()), (0, 0, None));
        }
    }
}
