//! A `multipart/form-data` body that the program receives by parts, so that its
//! size does not decide the memory of the server.
//!
//! Nothing is read from the peer until the program asks, and what it has not
//! taken yet is at most one frame: a slow program slows the peer down.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::{Body, Incoming};
use tokio::sync::watch;
use tokio::time::Instant;
use zirk_runtime_core::http_multipart::MultipartError;
use zirk_runtime_core::http_multipart_reader::{MultipartEvent, MultipartReader};
use zirk_runtime_core::http_router::HttpRouteTable;
use zirk_runtime_core::http_values::{Headers, HttpMethod, HttpRequestValues, PendingBody};

use crate::filesystem::UploadFolder;
use crate::http_body_memory::{BodyRoom, FREE_BYTES};
use crate::http_limits::ServerLimits;
use crate::http_upload_disk::StoredFile;

/// How long the peer of an upload may send nothing.
const IDLE: Duration = Duration::from_secs(30);
/// The least average speed of an upload.
const BYTES_PER_SECOND: u64 = 1024;
/// The largest body that a route can have whole.
const MOST_IN_MEMORY: usize = 16 * 1024 * 1024;
/// What is still read of a body that the program did not want, so that the
/// peer, which may be sending it, gets the answer.
const DISCARDED_BYTES: usize = 16 * 1024 * 1024;
const DISCARD_TIME: Duration = Duration::from_secs(5);
/// Pieces smaller than this are joined before they are written to disk.
const WRITTEN_BYTES: usize = 64 * 1024;

/// What a body may take. Times count only while the program waits for the peer.
#[derive(Debug, Clone, Copy)]
pub(crate) struct UploadBounds {
    pub body_bytes: u64,
    pub parts: usize,
    /// How long the peer may send nothing.
    pub idle: Duration,
    /// The least average speed, once `idle` has passed.
    pub bytes_per_second: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadError {
    TooLarge,
    TooManyParts,
    /// The form does not follow its format.
    Invalid,
    /// The peer sent nothing for too long, or too slowly.
    Timeout,
    /// The connection ended before the body.
    Disconnected,
    /// A file could not be kept on disk.
    Storage,
    /// The bodies in memory leave no room for this one.
    Overloaded,
}

impl From<MultipartError> for UploadError {
    fn from(error: MultipartError) -> Self {
        match error {
            MultipartError::BodyTooLarge => Self::TooLarge,
            MultipartError::TooManyParts => Self::TooManyParts,
            _ => Self::Invalid,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UploadEvent {
    Part(UploadPart),
    Data(Bytes),
}

pub(crate) struct Upload<B> {
    body: B,
    bounds: UploadBounds,
    /// `None` once the whole body was read.
    reader: Option<MultipartReader>,
    ready: VecDeque<UploadEvent>,
    received: u64,
    waited: Duration,
    /// What ended the body, which every later call repeats.
    failure: Option<UploadError>,
}

impl<B: Body<Data = Bytes> + Unpin> Upload<B> {
    /// Gives back a body that says from the start that it is too large, or that
    /// has no valid boundary.
    fn new(body: B, boundary: &str, bounds: UploadBounds) -> Result<Self, (UploadError, B)> {
        if body.size_hint().lower() > bounds.body_bytes {
            return Err((UploadError::TooLarge, body));
        }
        let reader = match MultipartReader::new(boundary, bounds.parts) {
            Ok(reader) => reader,
            Err(error) => return Err((error.into(), body)),
        };
        Ok(Self {
            body,
            bounds,
            reader: Some(reader),
            ready: VecDeque::new(),
            received: 0,
            waited: Duration::ZERO,
            failure: None,
        })
    }

    /// The next part, or the next bytes of the current one; `None` at the end
    /// of a complete body.
    pub(crate) async fn next(&mut self) -> Result<Option<UploadEvent>, UploadError> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Ok(Some(event));
            }
            if let Some(failure) = self.failure {
                return Err(failure);
            }
            if self.reader.is_none() {
                return Ok(None);
            }
            if let Err(failure) = self.receive().await {
                // What arrived before it is still given first.
                self.failure = Some(failure);
            }
        }
    }

    async fn receive(&mut self) -> Result<(), UploadError> {
        let began = Instant::now();
        let frame = tokio::time::timeout(self.allowance(), self.body.frame()).await;
        self.waited += began.elapsed();
        let ready = &mut self.ready;
        let mut keep = |event: MultipartEvent<'_>| {
            ready.push_back(match event {
                MultipartEvent::Part {
                    name,
                    filename,
                    content_type,
                } => UploadEvent::Part(UploadPart {
                    name,
                    filename,
                    content_type,
                }),
                MultipartEvent::Data(bytes) => UploadEvent::Data(Bytes::copy_from_slice(bytes)),
            });
            Ok::<_, UploadError>(())
        };
        match frame.map_err(|_| UploadError::Timeout)? {
            Some(Ok(frame)) => {
                let Ok(data) = frame.into_data() else {
                    return Ok(());
                };
                self.received = self.received.saturating_add(data.len() as u64);
                if self.received > self.bounds.body_bytes {
                    return Err(UploadError::TooLarge);
                }
                match &mut self.reader {
                    Some(reader) => reader.feed(&data, &mut keep),
                    None => Ok(()),
                }
            }
            Some(Err(_)) => Err(UploadError::Disconnected),
            None => match self.reader.take() {
                Some(reader) => reader.finish(&mut keep),
                None => Ok(()),
            },
        }
    }

    /// How long the peer may take to send more: until it has been silent for
    /// too long or its average is below the least one.
    fn allowance(&self) -> Duration {
        let Some(earned) = self.received.checked_div(self.bounds.bytes_per_second) else {
            return self.bounds.idle;
        };
        (self.bounds.idle + Duration::from_secs(earned))
            .saturating_sub(self.waited)
            .min(self.bounds.idle)
    }
}

/// The body that a route receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteBody {
    /// Whole, with the limit of the server.
    Usual,
    /// Whole, with its own limit.
    Whole(usize),
    /// By parts, with its own limit.
    Parts(u64),
}

/// The routes of a router that has some which receive their body by parts, or
/// with a limit of their own.
pub(crate) struct UploadRoutes {
    /// All of them, because the most specific one answers.
    table: HttpRouteTable,
    bodies: Vec<RouteBody>,
    receiving: AtomicUsize,
}

/// One of the uploads that a server receives at the same time.
struct Place(&'static AtomicUsize);

impl Place {
    fn take(receiving: &'static AtomicUsize, most: usize) -> Option<Self> {
        receiving
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |now| {
                (now < most).then_some(now + 1)
            })
            .ok()
            .map(|_| Self(receiving))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Every table that a server has used. They are few and small, and one that is
/// used again is not repeated.
static ROUTES: Mutex<Vec<(String, &'static UploadRoutes)>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl std::fmt::Debug for UploadRoutes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("UploadRoutes")
    }
}

/// There is one for each text.
impl PartialEq for UploadRoutes {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for UploadRoutes {}

impl UploadRoutes {
    /// Reads one line for each route: its method, its largest body, 0 for the
    /// one of the server, `parts` or `whole`, and its pattern.
    pub(crate) fn of(text: &str) -> Option<&'static Self> {
        let mut known = lock(&ROUTES);
        if let Some((_, routes)) = known.iter().find(|(of, _)| of == text) {
            return Some(routes);
        }
        let mut routes = Self {
            table: HttpRouteTable::new(),
            bodies: Vec::new(),
            receiving: AtomicUsize::new(0),
        };
        for line in text.lines() {
            let mut fields = line.splitn(4, ' ');
            let method = method_named(fields.next()?)?;
            let most = fields.next()?.parse().ok()?;
            routes.bodies.push(match (fields.next()?, most) {
                ("whole", 0) => RouteBody::Usual,
                ("whole", most) => {
                    let most = usize::try_from(most).ok()?;
                    RouteBody::Whole(Some(most).filter(|most| *most <= MOST_IN_MEMORY)?)
                }
                ("parts", 1..) => RouteBody::Parts(most),
                _ => return None,
            });
            routes.table.register(method, fields.next()?).ok()?;
        }
        let routes: &'static Self = Box::leak(Box::new(routes));
        known.push((text.to_owned(), routes));
        Some(routes)
    }

    /// What the route that answers receives.
    fn body(&self, request: &HttpRequestValues) -> RouteBody {
        (self.table.resolve(request.method, request.url.path()))
            .ok()
            .flatten()
            .map_or(RouteBody::Usual, |route| self.bodies[route.route_index])
    }

    /// The largest body of the route that answers, if it receives it whole and
    /// has its own limit.
    pub(crate) fn whole(&self, request: &HttpRequestValues) -> Option<usize> {
        match self.body(request) {
            RouteBody::Whole(most) => Some(most),
            RouteBody::Usual | RouteBody::Parts(_) => None,
        }
    }
}

fn method_named(name: &str) -> Option<HttpMethod> {
    use HttpMethod::{Connect, Delete, Get, Head, Options, Patch, Post, Put, Query, Trace};
    [
        Get, Head, Post, Put, Patch, Delete, Options, Connect, Trace, Query,
    ]
    .into_iter()
    .find(|method| method.as_str() == name)
}

/// Why a server answers for a route without calling it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NotReceived {
    TooLarge,
    Coded,
    Busy,
}

/// Leaves the body of `request` for the program if its route receives it by
/// parts. Gives the body back if not. What the program has of it in memory takes
/// its room from `memory`.
pub(crate) fn leave_pending(
    request: &mut HttpRequestValues,
    body: Incoming,
    http2: bool,
    limits: &ServerLimits,
    routes: &'static UploadRoutes,
    memory: &mut BodyRoom,
) -> Result<Option<Incoming>, NotReceived> {
    let RouteBody::Parts(most) = routes.body(request) else {
        return Ok(Some(body));
    };
    if body.is_end_stream() {
        return Ok(Some(body));
    }
    let bounds = UploadBounds {
        body_bytes: most,
        parts: limits.multipart_parts,
        idle: IDLE,
        bytes_per_second: BYTES_PER_SECOND,
    };
    let refused = if request.headers.get("content-encoding").is_some() {
        NotReceived::Coded
    } else if body.size_hint().lower() > most {
        NotReceived::TooLarge
    } else if let Some(place) = Place::take(&routes.receiving, limits.uploads_at_once) {
        let announced = body.size_hint().exact();
        let in_memory = announced.map_or(MOST_IN_MEMORY, |bytes| {
            usize::try_from(bytes).map_or(MOST_IN_MEMORY, |bytes| bytes.min(MOST_IN_MEMORY))
        });
        let (program, turns) = watch::channel(Some(Instant::now()));
        let progress = Arc::new(Progress {
            turns,
            complete: AtomicBool::new(false),
        });
        // A body that is no form is an error once the program asks for a part.
        let boundary = boundary_of(&request.headers).unwrap_or_default();
        let (reading, failure) = match Upload::new(body, &boundary, bounds) {
            Ok(upload) => (
                Some(Reading {
                    upload,
                    rest: Bytes::new(),
                    coming: None,
                    room: std::mem::take(memory),
                    in_memory,
                    whole: 0,
                }),
                None,
            ),
            Err((failure, body)) => {
                discard(body, http2);
                (None, Some(failure))
            }
        };
        request.pending = Some(PendingBody(Arc::new(PendingUpload {
            reading: Mutex::new(reading),
            failure,
            program,
            progress,
            http2,
            stored: Mutex::default(),
            _place: place,
        })));
        return Ok(None);
    } else {
        NotReceived::Busy
    };
    discard(body, http2);
    Err(refused)
}

fn boundary_of(headers: &Headers) -> Option<String> {
    let media = std::str::from_utf8(headers.get("content-type")?.as_bytes()).ok()?;
    let media = media.parse::<mime::Mime>().ok()?;
    (media.essence_str() == "multipart/form-data")
        .then(|| media.get_param(mime::BOUNDARY))?
        .map(|boundary| boundary.as_str().to_owned())
}

/// Reads, for a while, what the peer of an HTTP/1.1 connection is sending.
/// HTTP/2 tells it to stop.
fn discard(mut body: Incoming, http2: bool) {
    if http2 || body.is_end_stream() {
        return;
    }
    crate::network_future::runtime().spawn(async move {
        let mut left = DISCARDED_BYTES;
        let _ = tokio::time::timeout(DISCARD_TIME, async {
            while let Some(Ok(frame)) = body.frame().await {
                let length = frame.data_ref().map_or(0, Bytes::len);
                let Some(rest) = left.checked_sub(length) else {
                    break;
                };
                left = rest;
            }
        })
        .await;
    });
}

/// What the protocol side knows of an upload that the program receives.
pub(crate) struct Progress {
    /// Since when it is the turn of the program; `None` while it waits for the
    /// peer, which has its own limits.
    turns: watch::Receiver<Option<Instant>>,
    complete: AtomicBool,
}

impl Progress {
    pub(crate) fn of(request: &HttpRequestValues) -> Option<Arc<Self>> {
        pending_of(request).map(|upload| Arc::clone(&upload.progress))
    }

    /// Whether the whole body was read, so that another request can follow it.
    pub(crate) fn is_complete(&self) -> bool {
        self.complete.load(Ordering::Acquire)
    }

    /// Ends once the program has had `allowed` without asking for more.
    pub(crate) async fn overdue(&self, allowed: Duration) {
        let mut turns = self.turns.clone();
        loop {
            let since = *turns.borrow_and_update();
            let Some(since) = since else {
                if turns.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
                continue;
            };
            let end = tokio::time::sleep_until(since + allowed);
            tokio::pin!(end);
            tokio::select! {
                () = &mut end => return,
                changed = turns.changed() => if changed.is_err() {
                    return end.await;
                },
            }
        }
    }
}

struct Reading {
    upload: Upload<Incoming>,
    /// Bytes of the current part that did not fit in the last read.
    rest: Bytes,
    /// The next part, found while reading the current one.
    coming: Option<UploadPart>,
    /// For the parts that the program has whole.
    room: BodyRoom,
    /// The most that they may be, and what they are now.
    in_memory: usize,
    whole: usize,
}

impl Reading {
    /// Makes `rest` the next bytes of the current part; it is empty at its end.
    async fn fill(&mut self) -> Result<(), UploadError> {
        if self.rest.is_empty() && self.coming.is_none() {
            match self.upload.next().await? {
                Some(UploadEvent::Data(data)) => self.rest = data,
                Some(UploadEvent::Part(part)) => self.coming = Some(part),
                None => {}
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UploadPart {
    pub name: String,
    /// Untrusted; never a path.
    pub filename: Option<String>,
    pub content_type: Option<String>,
}

/// Why the program did not get what it asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadFailure {
    Upload(UploadError),
    Cancelled,
    /// Another task is reading it.
    Busy,
    /// The request was answered.
    Closed,
}

/// The body of a request whose route receives it by parts.
struct PendingUpload {
    /// Away while a task waits for more of it.
    reading: Mutex<Option<Reading>>,
    failure: Option<UploadError>,
    program: watch::Sender<Option<Instant>>,
    progress: Arc<Progress>,
    http2: bool,
    /// Its files on disk.
    stored: Mutex<Vec<u64>>,
    _place: Place,
}

impl Drop for PendingUpload {
    fn drop(&mut self) {
        let reading = self.reading.get_mut();
        let reading = reading.unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(reading) = reading.take()
            && !self.progress.is_complete()
        {
            discard(reading.upload.body, self.http2);
        }
        for number in lock(&self.stored).drain(..) {
            let file = stored().remove(&number);
            drop(file);
        }
    }
}

impl PendingUpload {
    fn read<T>(
        &self,
        ask: impl AsyncFnOnce(&mut Reading) -> Result<T, UploadError>,
    ) -> Result<T, ReadFailure> {
        if let Some(failure) = self.failure {
            return Err(ReadFailure::Upload(failure));
        }
        let mut reading = lock(&self.reading).take().ok_or(ReadFailure::Busy)?;
        self.program.send_replace(None);
        let answer = crate::network_future::block_on_current(ask(&mut reading));
        self.program.send_replace(Some(Instant::now()));
        if reading.upload.reader.is_none() && reading.upload.failure.is_none() {
            self.progress.complete.store(true, Ordering::Release);
        }
        *lock(&self.reading) = Some(reading);
        answer
            .map_err(|_| ReadFailure::Cancelled)?
            .map_err(ReadFailure::Upload)
    }

    /// Goes on to the next part, past what is left of the current one.
    fn next_part(&self) -> Result<Option<UploadPart>, ReadFailure> {
        self.read(async |reading| {
            reading.rest = Bytes::new();
            if let Some(part) = reading.coming.take() {
                return Ok(Some(part));
            }
            loop {
                match reading.upload.next().await? {
                    Some(UploadEvent::Part(part)) => return Ok(Some(part)),
                    Some(UploadEvent::Data(_)) => {}
                    None => return Ok(None),
                }
            }
        })
    }

    /// The next bytes of the current part, `most` at the most; `None` at its
    /// end.
    fn next_bytes(&self, most: usize) -> Result<Option<Bytes>, ReadFailure> {
        self.read(async |reading| {
            reading.fill().await?;
            let length = reading.rest.len().min(most);
            Ok((length > 0).then(|| reading.rest.split_to(length)))
        })
    }

    /// What is left of the current part, if it has `most` bytes at the most.
    fn whole_part(&self, most: usize) -> Result<Bytes, ReadFailure> {
        self.read(async |reading| {
            let mut whole = Vec::new();
            loop {
                reading.fill().await?;
                let bytes = std::mem::take(&mut reading.rest);
                if bytes.is_empty() {
                    if reading.upload.reader.is_none() {
                        reading.room.settle(reading.whole);
                    }
                    return Ok(whole.into());
                }
                if whole.len() + bytes.len() > most {
                    return Err(UploadError::TooLarge);
                }
                reading.whole += bytes.len();
                (reading.room)
                    .grow_up_to(reading.whole, reading.in_memory)
                    .await
                    .map_err(|_| UploadError::Overloaded)?;
                if whole.capacity() < whole.len() + bytes.len() && whole.len() > FREE_BYTES {
                    // The room is taken, so it grows once: each time would copy it
                    // with both copies in memory.
                    let left = reading.in_memory.max(reading.whole) - reading.whole;
                    whole.reserve_exact((left + bytes.len()).min(most - whole.len()));
                }
                whole.extend_from_slice(&bytes);
            }
        })
    }

    /// Writes what is left of the current part in a file, which lasts as long
    /// as the request.
    fn store_part(
        &self,
        folder: Option<UploadFolder>,
    ) -> Result<(u64, Arc<StoredFile>), ReadFailure> {
        let file = self.read(async |reading| {
            let mut file = on_disk(move || StoredFile::create(folder)).await?;
            let mut waiting = Vec::new();
            loop {
                reading.fill().await?;
                let piece = std::mem::take(&mut reading.rest);
                let ended = piece.is_empty();
                if waiting.is_empty() && piece.len() >= WRITTEN_BYTES {
                    file = on_disk(move || file.write(&piece).map(|()| file)).await?;
                    continue;
                }
                waiting.extend_from_slice(&piece);
                if !waiting.is_empty() && (ended || waiting.len() >= WRITTEN_BYTES) {
                    (file, waiting) = on_disk(move || {
                        file.write(&waiting)?;
                        waiting.clear();
                        Ok((file, waiting))
                    })
                    .await?;
                }
                if ended {
                    return Ok(file);
                }
            }
        })?;
        let (number, file) = keep(file, None);
        lock(&self.stored).push(number);
        Ok((number, file))
    }
}

fn pending_of(request: &HttpRequestValues) -> Option<Arc<PendingUpload>> {
    Arc::clone(&request.pending.as_ref()?.0).downcast().ok()
}

/// The task that received the request, in its executor.
type Owner = (u64, crate::task::TaskId);

/// By number.
type OpenUploads = HashMap<u64, (Owner, Arc<PendingUpload>)>;

static OPEN: OnceLock<Mutex<OpenUploads>> = OnceLock::new();
static NEXT: AtomicU64 = AtomicU64::new(1);

fn open() -> std::sync::MutexGuard<'static, OpenUploads> {
    lock(OPEN.get_or_init(Mutex::default))
}

fn current_owner() -> Owner {
    (
        crate::executor::current_executor_id(),
        crate::executor::current_task(),
    )
}

/// Lets the program read the body of a request until this is dropped.
pub(crate) struct OpenUpload(u64);

impl OpenUpload {
    pub(crate) fn of(request: &HttpRequestValues) -> Option<Self> {
        let upload = pending_of(request)?;
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        open().insert(number, (current_owner(), upload));
        Some(Self(number))
    }
}

impl Drop for OpenUpload {
    fn drop(&mut self) {
        let closed = open().remove(&self.0);
        drop(closed);
    }
}

/// The number of the body that the request of the current task has pending.
pub(crate) fn of_current_task() -> Option<u64> {
    let owner = current_owner();
    (open().iter())
        .find(|(_, (of, _))| *of == owner)
        .map(|(number, _)| *number)
}

fn opened(number: u64) -> Result<Arc<PendingUpload>, ReadFailure> {
    open()
        .get(&number)
        .map(|(_, upload)| Arc::clone(upload))
        .ok_or(ReadFailure::Closed)
}

pub(crate) fn next_part(number: u64) -> Result<Option<UploadPart>, ReadFailure> {
    opened(number)?.next_part()
}

pub(crate) fn next_bytes(number: u64, most: usize) -> Result<Option<Bytes>, ReadFailure> {
    opened(number)?.next_bytes(most)
}

pub(crate) fn whole_part(number: u64, most: usize) -> Result<Bytes, ReadFailure> {
    opened(number)?.whole_part(most)
}

/// A file of a form, and the task that it belongs to if no server received it.
type Stored = (Option<Owner>, Arc<StoredFile>);

static STORED: OnceLock<Mutex<HashMap<u64, Stored>>> = OnceLock::new();

thread_local! {
    /// Where the next read of a stored file starts. The program reads right
    /// after it says so, without letting another task run.
    static FROM: Cell<u64> = const { Cell::new(0) };
}

fn stored() -> std::sync::MutexGuard<'static, HashMap<u64, Stored>> {
    lock(STORED.get_or_init(Mutex::default))
}

fn keep(file: StoredFile, owner: Option<Owner>) -> (u64, Arc<StoredFile>) {
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let file = Arc::new(file);
    stored().insert(number, (owner, Arc::clone(&file)));
    (number, file)
}

/// Runs work of the disk where it does not stop the other requests.
async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, UploadError> {
    match crate::network_future::runtime().spawn_blocking(work).await {
        Ok(Ok(value)) => Ok(value),
        _ => Err(UploadError::Storage),
    }
}

/// In `folder`, or in a temporary directory.
pub(crate) fn store_part(
    number: u64,
    folder: Option<UploadFolder>,
) -> Result<(u64, Arc<StoredFile>), ReadFailure> {
    opened(number)?.store_part(folder)
}

/// Leaves a file in the folder that the program chose, or with 0 every one that
/// the current request has.
pub(crate) fn keep_stored(number: u64) {
    if number != 0 {
        if let Some((_, file)) = stored().get(&number) {
            file.keep();
        }
        return;
    }
    let received = of_current_task()
        .and_then(|number| opened(number).ok())
        .map(|upload| lock(&upload.stored).clone())
        .unwrap_or_default();
    let owner = current_owner();
    for (number, (of, file)) in stored().iter() {
        if *of == Some(owner) || received.contains(number) {
            file.keep();
        }
    }
}

/// Keeps on disk a part of a request that no client sent, until the task ends.
pub(crate) fn store_bytes(
    bytes: Vec<u8>,
    folder: Option<UploadFolder>,
) -> Result<(u64, Arc<StoredFile>), ReadFailure> {
    let store = on_disk(move || {
        let mut file = StoredFile::create(folder)?;
        file.write(&bytes)?;
        Ok(file)
    });
    let file = crate::network_future::block_on_current(store)
        .map_err(|_| ReadFailure::Cancelled)?
        .map_err(ReadFailure::Upload)?;
    Ok(keep(file, Some(current_owner())))
}

pub(crate) fn read_from(offset: u64) {
    FROM.set(offset);
}

pub(crate) fn stored_bytes(number: u64, most: usize) -> Result<Option<Bytes>, ReadFailure> {
    let offset = FROM.take();
    let found = (stored().get(&number)).map(|(_, file)| Arc::clone(file));
    let file = found.ok_or(ReadFailure::Closed)?;
    let read = on_disk(move || file.read(offset, most));
    let bytes = crate::network_future::block_on_current(read)
        .map_err(|_| ReadFailure::Cancelled)?
        .map_err(ReadFailure::Upload)?;
    Ok((!bytes.is_empty()).then(|| bytes.into()))
}

/// The task ended, so what it kept of requests without a server goes away.
pub(crate) fn close_task_files(task: crate::task::TaskId) {
    let Some(files) = STORED.get() else {
        return;
    };
    let owner = Some((crate::executor::current_executor_id(), task));
    let ended: Vec<Stored> = lock(files)
        .extract_if(|_, (of, _)| *of == owner)
        .map(|(_, file)| file)
        .collect();
    drop(ended);
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::body::Frame;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    type Piece = (Duration, Result<&'static [u8], ()>);

    /// Gives each piece after its time.
    struct Slow {
        pieces: VecDeque<Piece>,
        wait: Option<Pin<Box<tokio::time::Sleep>>>,
        asked: usize,
    }

    impl Body for Slow {
        type Data = Bytes;
        type Error = ();

        fn poll_frame(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, ()>>> {
            let Some((after, _)) = self.pieces.front() else {
                return Poll::Ready(None);
            };
            let after = *after;
            let wait = (self.wait).get_or_insert_with(|| Box::pin(tokio::time::sleep(after)));
            std::task::ready!(wait.as_mut().poll(context));
            self.wait = None;
            self.asked += 1;
            let piece = self.pieces.pop_front().map(|(_, piece)| piece);
            Poll::Ready(piece.map(|piece| piece.map(|data| Frame::data(Bytes::from_static(data)))))
        }
    }

    const BOUNDS: UploadBounds = UploadBounds {
        body_bytes: 1 << 40,
        parts: 8,
        idle: Duration::from_secs(30),
        bytes_per_second: 1024,
    };

    fn upload(bounds: UploadBounds, pieces: impl IntoIterator<Item = Piece>) -> Upload<Slow> {
        let body = Slow {
            pieces: pieces.into_iter().collect(),
            wait: None,
            asked: 0,
        };
        Upload::new(body, "XX", bounds).ok().unwrap()
    }

    fn run<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(future)
    }

    const START: &[u8] =
        b"--XX\r\ncontent-disposition: form-data; name=\"a\"; filename=\"f\"\r\n\r\n";
    const END: &[u8] = b"\r\n--XX--\r\n";
    const KIB: &[u8] = &[b'x'; 1024];

    async fn sizes(upload: &mut Upload<Slow>) -> Result<(usize, usize), UploadError> {
        let (mut parts, mut bytes) = (0, 0);
        while let Some(event) = upload.next().await? {
            match event {
                UploadEvent::Part(_) => parts += 1,
                UploadEvent::Data(data) => bytes += data.len(),
            }
        }
        Ok((parts, bytes))
    }

    fn after(seconds: u64, data: &'static [u8]) -> Piece {
        (Duration::from_secs(seconds), Ok(data))
    }

    #[test]
    fn gives_the_parts_while_they_arrive_and_asks_for_no_more_than_it_gives() {
        run(async {
            let mut upload = upload(BOUNDS, [after(0, START), after(0, KIB), after(0, END)]);
            let first = upload.next().await.unwrap();
            assert!(matches!(first, Some(UploadEvent::Part(_))));
            assert_eq!(upload.body.asked, 1);
            assert_eq!(sizes(&mut upload).await, Ok((0, 1024)));
            assert_eq!(upload.next().await, Ok(None));
        });
    }

    #[test]
    fn a_slow_body_that_advances_is_received_whole() {
        run(async {
            // 1 KiB each second for ten minutes.
            let pieces = [after(0, START)]
                .into_iter()
                .chain((0..600).map(|_| after(1, KIB)))
                .chain([after(1, END)]);
            let mut upload = upload(BOUNDS, pieces);
            assert_eq!(sizes(&mut upload).await, Ok((1, 600 * 1024)));
        });
    }

    #[test]
    fn a_silent_body_and_one_below_the_least_speed_end() {
        run(async {
            let mut silent = upload(BOUNDS, [after(0, START), after(31, KIB)]);
            assert_eq!(sizes(&mut silent).await, Err(UploadError::Timeout));
            let drops = (0..600).map(|_| after(5, b"x" as &[u8]));
            let mut dripping = upload(BOUNDS, [after(0, START)].into_iter().chain(drops));
            let began = Instant::now();
            assert_eq!(sizes(&mut dripping).await, Err(UploadError::Timeout));
            assert!(began.elapsed() < Duration::from_secs(40));
        });
    }

    #[test]
    fn the_time_of_the_program_does_not_count() {
        run(async {
            let mut upload = upload(BOUNDS, [after(0, START), after(14, KIB), after(14, END)]);
            let mut bytes = 0;
            while let Some(event) = upload.next().await.unwrap() {
                if let UploadEvent::Data(data) = event {
                    bytes += data.len();
                }
                tokio::time::sleep(Duration::from_secs(300)).await;
            }
            assert_eq!(bytes, 1024);
        });
    }

    #[test]
    fn a_body_over_its_limit_or_cut_or_wrong_is_an_error() {
        run(async {
            let small = UploadBounds {
                body_bytes: 1500,
                ..BOUNDS
            };
            let mut large = upload(small, [after(0, START), after(0, KIB), after(0, KIB)]);
            assert_eq!(sizes(&mut large).await, Err(UploadError::TooLarge));
            assert_eq!(large.next().await, Err(UploadError::TooLarge));
            let cut = [after(0, START), (Duration::ZERO, Err(()))];
            let mut cut = upload(BOUNDS, cut);
            assert_eq!(sizes(&mut cut).await, Err(UploadError::Disconnected));
            let mut unfinished = upload(BOUNDS, [after(0, START), after(0, KIB)]);
            assert_eq!(sizes(&mut unfinished).await, Err(UploadError::Invalid));
            let known = http_body_util::Full::new(Bytes::from_static(KIB));
            let tiny = UploadBounds {
                body_bytes: 1023,
                ..BOUNDS
            };
            assert_eq!(
                Upload::new(known, "XX", tiny).err().map(|(error, _)| error),
                Some(UploadError::TooLarge)
            );
        });
    }

    #[tokio::test(start_paused = true)]
    async fn the_time_of_the_peer_is_not_of_the_program() {
        let (program, turns) = watch::channel(Some(Instant::now()));
        let progress = Progress {
            turns,
            complete: AtomicBool::new(false),
        };
        let began = Instant::now();
        let overdue = tokio::spawn(async move {
            progress.overdue(Duration::from_secs(30)).await;
            began.elapsed()
        });
        tokio::time::sleep(Duration::from_secs(20)).await;
        program.send_replace(None);
        tokio::time::sleep(Duration::from_secs(600)).await;
        program.send_replace(Some(Instant::now()));
        let taken = overdue.await.unwrap();
        assert_eq!(taken.as_secs(), 650);
    }

    #[test]
    fn half_of_the_handlers_receive_uploads_and_each_gives_its_place_back() {
        static RECEIVING: AtomicUsize = AtomicUsize::new(0);
        use crate::http_limits::uploads_for;
        let most = |handlers| uploads_for(handlers, None);
        assert_eq!([1, 64, 1024, 4096].map(most), [16, 32, 256, 256]);
        // A container of 256 MiB, and one of 8 GiB.
        assert_eq!(uploads_for(1024, Some(256 << 20)), 128);
        assert_eq!(uploads_for(1024, Some(8 << 30)), 256);
        let mut places: Vec<_> = (0..32)
            .map(|_| Place::take(&RECEIVING, 32).unwrap())
            .collect();
        assert!(Place::take(&RECEIVING, 32).is_none());
        places.pop();
        assert!(Place::take(&RECEIVING, 32).is_some());
        drop(places);
        assert_eq!(RECEIVING.load(Ordering::Acquire), 0);
    }

    #[test]
    fn the_most_specific_route_decides_how_a_body_is_received() {
        const ROUTES: &str =
            "POST 500 parts /files/:id\nPOST 0 whole /files/whole\nPOST 90 whole /files/short\n";
        let routes = UploadRoutes::of(ROUTES).unwrap();
        let again = UploadRoutes::of(ROUTES).unwrap();
        assert!(std::ptr::eq(routes, again));
        let body = |method, path: &str| {
            let route = routes.table.resolve(method, path).unwrap();
            route.map(|route| routes.bodies[route.route_index])
        };
        assert_eq!(
            body(HttpMethod::Post, "/files/7"),
            Some(RouteBody::Parts(500))
        );
        assert_eq!(
            body(HttpMethod::Post, "/files/whole"),
            Some(RouteBody::Usual)
        );
        assert_eq!(
            body(HttpMethod::Post, "/files/short"),
            Some(RouteBody::Whole(90))
        );
        assert_eq!(body(HttpMethod::Post, "/other"), None);
        for wrong in [
            "POST x parts /files",
            "POST 0 parts /files",
            "POST 16777217 whole /files",
            "POST 5 /files",
        ] {
            assert!(UploadRoutes::of(wrong).is_none(), "{wrong}");
        }
    }
}
