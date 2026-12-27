use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep};

#[cfg(test)]
mod tests;

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

struct Budget {
    preface: usize,
    header: [u8; 9],
    used: usize,
    remaining: usize,
    start: Instant,
    count: usize,
    control: usize,
    fragments: usize,
    compressed: usize,
    continuation: bool,
    first: bool,
    completed: u64,
}

impl Budget {
    fn new() -> Self {
        Self {
            preface: 24,
            header: [0; 9],
            used: 0,
            remaining: 0,
            start: Instant::now(),
            count: 0,
            control: 0,
            fragments: 0,
            compressed: 0,
            continuation: false,
            first: true,
            completed: 0,
        }
    }

    fn frame(&mut self) -> io::Result<()> {
        let [a, b, c, kind, flags, _, _, _, _] = self.header;
        let len = u32::from_be_bytes([0, a, b, c]) as usize;
        if self.start.elapsed() >= Duration::from_secs(1) {
            self.start = Instant::now();
            self.count = 0;
            self.control = 0;
        }
        self.count += 1;
        if !matches!(kind, 0 | 1 | 9) {
            self.control += 1;
        }
        if len > 16384
            || self.count > 2048
            || self.control > 128
            || (self.first && kind != 4)
            || self.continuation != (kind == 9)
        {
            return Err(invalid());
        }
        if matches!(kind, 1 | 9) {
            self.fragments += 1;
            self.compressed += len;
            if self.fragments > 4 || self.compressed > 16384 {
                return Err(invalid());
            }
            self.continuation = flags & 4 == 0;
            if !self.continuation {
                self.fragments = 0;
                self.compressed = 0;
            }
        }
        self.first = false;
        self.remaining = len;
        self.used = 0;
        Ok(())
    }

    fn consume(&mut self, mut input: &[u8]) -> io::Result<()> {
        while !input.is_empty() {
            if self.preface > 0 || self.remaining > 0 {
                let left = if self.preface > 0 {
                    &mut self.preface
                } else {
                    &mut self.remaining
                };
                let take = input.len().min(*left);
                input = input.get(take..).ok_or_else(invalid)?;
                *left -= take;
            } else {
                let (byte, rest) = input.split_first().ok_or_else(invalid)?;
                *self.header.get_mut(self.used).ok_or_else(invalid)? = *byte;
                self.used += 1;
                input = rest;
                if self.used == 9 {
                    self.frame()?;
                }
            }
            if !self.pending() {
                self.completed += 1;
            }
        }
        Ok(())
    }

    fn pending(&self) -> bool {
        self.first || self.remaining != 0 || self.used != 0 || self.continuation
    }
}

pub(super) struct Limited<T> {
    inner: T,
    budget: Budget,
    deadline: Option<Pin<Box<Sleep>>>,
    blocked: Option<(Output, Pin<Box<Sleep>>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Output {
    Write,
    Flush,
    Shutdown,
}

impl<T> Limited<T> {
    pub(super) fn new(inner: T) -> Self {
        Self {
            inner,
            budget: Budget::new(),
            deadline: Some(Box::pin(tokio::time::sleep(Duration::from_secs(5)))),
            blocked: None,
        }
    }
}

impl<T: AsyncWrite + Unpin> Limited<T> {
    fn poll_output<R>(
        &mut self,
        cx: &mut Context<'_>,
        step: Output,
        operation: impl FnOnce(Pin<&mut T>, &mut Context<'_>) -> Poll<io::Result<R>>,
    ) -> Poll<io::Result<R>> {
        if self
            .blocked
            .as_mut()
            .is_some_and(|(_, timer)| timer.as_mut().poll(cx).is_ready())
        {
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        let result = operation(Pin::new(&mut self.inner), cx);
        if result.is_ready()
            && self
                .blocked
                .as_ref()
                .is_some_and(|(waiting, _)| *waiting == step)
        {
            self.blocked = None;
        } else if result.is_pending() && self.blocked.is_none() {
            let mut timer = Box::pin(tokio::time::sleep(super::outbound::WRITE_LIMIT));
            if timer.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
            }
            self.blocked = Some((step, timer));
        }
        result
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Limited<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this
            .deadline
            .as_mut()
            .is_some_and(|timer| timer.as_mut().poll(cx).is_ready())
        {
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        let completed = this.budget.completed;
        let before = buf.filled().len();
        std::task::ready!(Pin::new(&mut this.inner).poll_read(cx, buf))?;
        let bytes = buf.filled().get(before..).ok_or_else(invalid)?;
        if let Err(error) = this.budget.consume(bytes) {
            buf.set_filled(before);
            return Poll::Ready(Err(error));
        }
        if !this.budget.pending() {
            this.deadline = None;
        } else if this.deadline.is_none() || completed != this.budget.completed {
            this.deadline = Some(Box::pin(tokio::time::sleep(Duration::from_secs(5))));
        }
        Poll::Ready(Ok(()))
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Limited<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.get_mut()
            .poll_output(cx, Output::Write, |inner, cx| inner.poll_write(cx, buf))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut()
            .poll_output(cx, Output::Flush, |inner, cx| inner.poll_flush(cx))
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut()
            .poll_output(cx, Output::Shutdown, |inner, cx| inner.poll_shutdown(cx))
    }
}
