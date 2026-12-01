//! Walking every page of a list route.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

use crate::error::{ApiError, Error};

/// One list call's items and whether to ask for the next page.
pub(crate) struct Page<T> {
    pub(crate) items: Vec<T>,
    pub(crate) has_more: bool,
}

pub(crate) type PageFuture<T> = Pin<Box<dyn Future<Output = Result<Page<T>, Error>> + Send>>;
pub(crate) type Fetch<T> = Box<dyn FnMut(Option<String>) -> PageFuture<T> + Send>;

/// Walks a list route a page at a time, passing the last item's id as `after`. A route whose
/// envelope has `has_more` stops when it is false; one without (`contacts.list`) stops on an empty
/// page. The first error is returned once and ends the walk.
///
/// ```no_run
/// # async fn run(client: rasket::Client) -> Result<(), rasket::Error> {
/// let mut domains = client.domains.list_all(None, None);
/// while let Some(domain) = domains.next().await {
///     println!("{}", domain?.name);
/// }
/// # Ok(())
/// # }
/// ```
pub struct Paginator<T> {
    fetch: Option<Fetch<T>>,
    id: fn(&T) -> Option<String>,
    buffer: VecDeque<T>,
    after: Option<String>,
    more: bool,
    refusal: Option<ApiError>,
}

impl<T> fmt::Debug for Paginator<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Paginator")
            .field("buffered", &self.buffer.len())
            .field("after", &self.after)
            .field("more", &self.more)
            .finish_non_exhaustive()
    }
}

impl<T> Paginator<T> {
    pub(crate) fn new(fetch: Fetch<T>, id: fn(&T) -> Option<String>) -> Self {
        Paginator {
            fetch: Some(fetch),
            id,
            buffer: VecDeque::new(),
            after: None,
            more: true,
            refusal: None,
        }
    }

    /// A walk that yields one client refusal: `before` cannot page forward.
    pub(crate) fn refuse_before() -> Self {
        Paginator {
            fetch: None,
            id: |_| None,
            buffer: VecDeque::new(),
            after: None,
            more: false,
            refusal: Some(ApiError::client(
                400,
                "validation_error",
                "A paging walk moves forward with after; leave before unset.",
            )),
        }
    }

    /// The next item, the first error (once), or `None` when the walk is over.
    pub async fn next(&mut self) -> Option<Result<T, Error>> {
        loop {
            if let Some(item) = self.buffer.pop_front() {
                return Some(Ok(item));
            }
            if let Some(refusal) = self.refusal.take() {
                return Some(Err(Error::from(refusal)));
            }
            if !self.more {
                return None;
            }
            let fetch = self.fetch.as_mut()?;
            match fetch(self.after.take()).await {
                Err(error) => {
                    self.more = false;
                    self.fetch = None;
                    return Some(Err(error));
                }
                Ok(page) => {
                    self.more = page.has_more && !page.items.is_empty();
                    if self.more {
                        match page.items.last().and_then(self.id) {
                            Some(last) if !last.is_empty() => self.after = Some(last),
                            _ => {
                                self.more = false;
                                self.refusal = Some(ApiError::client(
                                    0,
                                    crate::error::UNKNOWN_ERROR_NAME,
                                    "A listed item has no id to page from.",
                                ));
                            }
                        }
                    }
                    self.buffer.extend(page.items);
                }
            }
        }
    }
}
