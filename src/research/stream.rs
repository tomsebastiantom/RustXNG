//! Typed progress events and the stream that carries them.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures::Stream;
use serde::Serialize;
use tokio::sync::{mpsc, watch};

use super::{CancelHandle, ResearchBudget, ResearchOptions, ResearchReport, execute};
use crate::aggregator::Searcher;

/// Events buffered for a slow reader before the run waits for it.
const EVENT_BUFFER: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StageState {
    Started,
    Completed,
}

/// One progress event; the JSON carries its kind in `type`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResearchEvent {
    /// A stage boundary. A stage cut short never reports `completed`.
    Stage {
        stage: u8,
        name: &'static str,
        state: StageState,
    },
    /// A query was sent to the search engines.
    Query { stage: u8, query: String },
    /// A source was found, or with `fetched` its page was read.
    Source {
        stage: u8,
        url: String,
        title: String,
        query: String,
        excerpt: String,
        fetched: bool,
    },
    /// The evidence bundle of the final report is ready.
    Evidence {
        sources: usize,
        independent_sources: usize,
        quotes: usize,
        conflicts: usize,
    },
    /// Something failed without ending the run.
    Warning { message: String },
    /// The final report; always the last event.
    Done { report: Box<ResearchReport> },
}

impl ResearchEvent {
    /// The event name, equal to the `type` field.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Stage { .. } => "stage",
            Self::Query { .. } => "query",
            Self::Source { .. } => "source",
            Self::Evidence { .. } => "evidence",
            Self::Warning { .. } => "warning",
            Self::Done { .. } => "done",
        }
    }
}

/// Where a run reports its progress.
#[derive(Debug, Clone)]
pub struct EventSink(Option<mpsc::Sender<ResearchEvent>>);

impl EventSink {
    pub fn none() -> Self {
        Self(None)
    }

    pub fn new(sender: mpsc::Sender<ResearchEvent>) -> Self {
        Self(Some(sender))
    }

    pub(crate) fn try_emit(&self, event: ResearchEvent) {
        if let Some(sender) = &self.0 {
            let _ = sender.try_send(event);
        }
    }

    /// Sends one event. A stalled reader slows the run down, but never past
    /// its deadline or cancellation.
    pub(crate) async fn emit(&self, budget: &ResearchBudget, event: ResearchEvent) {
        let Some(sender) = &self.0 else {
            return;
        };
        match sender.try_send(event) {
            Err(mpsc::error::TrySendError::Full(event)) => {
                let _ = budget.run(sender.send(event)).await;
            }
            // A closed channel means the reader left; its stream cancels us.
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
}

/// Resolves once shutdown is signalled; never if the sender is gone unsignalled.
pub(crate) async fn shutdown_requested(mut signal: watch::Receiver<bool>) {
    if signal.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// The events of a background run. Dropping the stream cancels the run.
#[derive(Debug)]
pub struct ResearchStream {
    events: mpsc::Receiver<ResearchEvent>,
    cancel: Arc<CancelHandle>,
}

impl ResearchStream {
    /// Starts a run on the current runtime. `slot` is released as soon as the
    /// work ends, so a slow reader of the last event cannot hold it.
    pub fn spawn<S: Send + 'static>(
        searcher: Arc<Searcher>,
        options: ResearchOptions,
        slot: S,
    ) -> Self {
        Self::spawn_until(searcher, options, slot, watch::channel(false).1)
    }

    /// Like [`Self::spawn`], but `shutdown` cancels the run, which still ends
    /// with its `done` event.
    pub fn spawn_until<S: Send + 'static>(
        searcher: Arc<Searcher>,
        options: ResearchOptions,
        slot: S,
        shutdown: watch::Receiver<bool>,
    ) -> Self {
        let (sender, events) = mpsc::channel(EVENT_BUFFER + 1);
        // Progress cannot occupy the terminal event's slot.
        let terminal = sender
            .clone()
            .try_reserve_owned()
            .expect("new event channel");
        let (cancel, token) = CancelHandle::new();
        let cancel = Arc::new(cancel);
        let canceller = cancel.clone();
        tokio::spawn(async move {
            let sink = EventSink::new(sender);
            let mut run = std::pin::pin!(execute(&searcher, &options, token, sink));
            let report = tokio::select! {
                report = &mut run => report,
                () = shutdown_requested(shutdown) => {
                    canceller.cancel();
                    run.await
                }
            };
            drop(slot);
            let done = ResearchEvent::Done {
                report: Box::new(report),
            };
            terminal.send(done);
        });
        Self { events, cancel }
    }
}

impl Stream for ResearchStream {
    type Item = ResearchEvent;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.events.poll_recv(context)
    }
}

impl Drop for ResearchStream {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
