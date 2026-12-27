use axum::body::{Body, Bytes};
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use std::convert::Infallible;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::sync::{Notify, oneshot};

#[cfg(test)]
mod tests;

const SEGMENT: usize = 16384;
pub(super) const WRITE_LIMIT: Duration = Duration::from_secs(5);

tokio::task_local! {
    static RESPONSE_STARTED: Arc<Notify>;
}

pub(super) async fn drive(work: impl Future<Output = ()>) {
    let started = Arc::new(Notify::new());
    let stream = RESPONSE_STARTED.scope(started.clone(), work);
    tokio::pin!(stream);
    tokio::select! {
        biased;
        ()=&mut stream => (),
        ()=started.notified()=>{
            if tokio::time::timeout(WRITE_LIMIT,&mut stream).await.is_err() {
                ferrum_observability::event("http.stream_failed",Some(ferrum_error::error_code!("http.timeout")));
            }
        }
    }
}

struct Segment {
    bytes: Bytes,
    _lease: oneshot::Sender<Infallible>,
}

impl AsRef<[u8]> for Segment {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

pub(super) struct Outbound {
    body: Body,
    pending: Bytes,
    outstanding: Option<oneshot::Receiver<Infallible>>,
}

impl Outbound {
    pub(super) fn response(
        response: axum::response::Response,
    ) -> io::Result<hyper::Response<Self>> {
        RESPONSE_STARTED
            .try_with(|ready| ready.notify_one())
            .map_err(|_| io::ErrorKind::InvalidData)?;
        Ok(response.map(Self::new))
    }

    fn new(body: Body) -> Self {
        Self {
            body,
            pending: Bytes::new(),
            outstanding: None,
        }
    }

    fn segment(&mut self) -> Frame<Bytes> {
        let (lease, release) = oneshot::channel();
        let size = SEGMENT.min(self.pending.len());
        let bytes = self.pending.split_to(size);
        self.outstanding = Some(release);
        Frame::data(Bytes::from_owner(Segment {
            bytes,
            _lease: lease,
        }))
    }
}

impl HttpBody for Outbound {
    type Data = Bytes;
    type Error = axum::Error;

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream() && self.pending.is_empty() && self.outstanding.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        let mut hint = self.body.size_hint();
        if let Some(len) = hint.exact() {
            hint.set_exact(len.saturating_add(self.pending.len() as u64));
        }
        hint
    }

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let state = self.get_mut();
        if let Some(receipt) = &mut state.outstanding {
            if Pin::new(receipt).poll(cx).is_pending() {
                return Poll::Pending;
            }
            state.outstanding = None;
        }
        if state.pending.is_empty() {
            let next = ready!(Pin::new(&mut state.body).poll_frame(cx));
            let Some(Ok(frame)) = next else {
                return Poll::Ready(next);
            };
            match frame.into_data() {
                Ok(bytes) => state.pending = bytes,
                Err(other) => return Poll::Ready(Some(Ok(other))),
            }
        }
        Poll::Ready(Some(Ok(state.segment())))
    }
}
