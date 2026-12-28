//! The extra `redis` (CAC-8): the servers of an app share its cache, without code in the app
//! (docs/decisions/0006-caching.md).
//!
//! Only this process talks to Redis, so the app never sees its address (SEC-1). A worker asks over a socket
//! of its own, and the memory of each worker comes first: it asks only for what it does not know, or what
//! another server changed meanwhile. Whoever changes something tells everybody.
//!
//! Without Redis each server works alone, as under `next start`. What it revalidates meanwhile reaches the
//! others when Redis is back.
//!
//! In Redis, everything of one build starts with `next-rs:<app>:<hash of the build>:`
//!
//! - `<sha-256>`: a page or a value: a hash with `at`, its time, and `value`;
//! - `news`: a hash with each revalidated tag and each page of the build that has a newer version. For the
//!   servers that start later. It is also the name of the channel that tells the others. Each server that runs
//!   has a mark in it, `server:<id>`: without its mark, Redis lost the news.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use next_rs_protocol::control::Tag;
use next_rs_supervisor::{Change, log};
use redis::aio::MultiplexedConnection;
use redis::{
    AsyncConnectionConfig, Client, IntoConnectionInfo as _, ProtocolVersion, PushInfo, PushKind,
    RedisError, Script, Value,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Notify, Semaphore, broadcast, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout, timeout_at};

use crate::service::readable;

/// A request waits this long for Redis, once: then we go on without it until it answers again.
const PATIENCE: Duration = Duration::from_secs(1);
/// How long a new connection can take, with all that we ask first.
const CONNECT: Duration = Duration::from_secs(5);
/// How often we look whether Redis is still there. A connection can end without a word.
const LOOK: Duration = Duration::from_secs(5);
const AGAIN: Duration = Duration::from_secs(1);
/// Nobody deletes the keys of a build that is gone. In seconds.
const MOST_AGE: u32 = 30 * 24 * 60 * 60;
/// The longest message of a worker.
const MAX_FRAME: usize = 64 * 1024 * 1024;
/// How many questions of one worker wait for Redis at a time.
const MOST_QUESTIONS: usize = 64;

/// The address of a Redis, or of what speaks its language, such as Valkey.
#[derive(Clone)]
pub struct Redis(Client);

/// Without the address, which can have a password (SEC-1).
impl std::fmt::Debug for Redis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Redis")
    }
}

impl std::str::FromStr for Redis {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        // Without the text and without the error, which can have a part of it (SEC-1).
        let error = "expected the address of a Redis, such as redis://127.0.0.1:6379, rediss://user:password@host or unix:///run/redis.sock";
        let info = text.into_connection_info().map_err(|_| error)?;
        // It can tell us something while we ask for something else, on one connection.
        let settings = info.redis_settings().clone();
        let settings = settings.set_protocol(ProtocolVersion::RESP3);
        let client = Client::open(info.set_redis_settings(settings));
        client.map(Self).map_err(|_| error)
    }
}

/// Something that all servers of the app have to know.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct News {
    /// Milliseconds since 1970. The newest wins.
    at: f64,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum What {
    /// The app revalidated it.
    Tag(Tag),
    /// A page of the build has a newer version: its key.
    Page(String),
    /// The app wanted this to be new (`res.revalidate()`): the key of a page, or of the data in it. Versions from
    /// before are old, as with a tag. It is not in `Page`, or a later version by the timer would hide it.
    Asked(String),
}

impl What {
    /// Its name in `news`.
    pub fn field(&self) -> String {
        match self {
            Self::Tag(tag) => format!("tag:{}", tag.tag),
            Self::Page(key) => key.clone(),
            // Data first, so that nobody makes a new page from old data.
            Self::Asked(key) if key.starts_with("page:") => format!("asked:2:{key}"),
            Self::Asked(key) => format!("asked:1:{key}"),
        }
    }
}

/// What goes through the channel.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Message {
    News(News),
    /// A worker put something new under this key.
    Entry {
        /// Which worker. It knows that itself.
        by: String,
        key: String,
    },
}

/// What a worker must not take from its own memory any more, without a look here.
#[derive(Clone)]
enum Forget {
    Key { by: String, key: String },
    All,
}

/// Keeps what is newer, and tells the others. Two servers can make the same page at the same time, and then
/// all have to end with the same one.
static PUT: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        "local at = redis.call('HGET', KEYS[1], 'at')
        if at and tonumber(at) >= tonumber(ARGV[1]) then return 0 end
        redis.call('HSET', KEYS[1], 'at', ARGV[1], 'value', ARGV[2])
        redis.call('EXPIRE', KEYS[1], ARGV[3])
        redis.call('PUBLISH', KEYS[2], ARGV[4])
        return 1",
    )
});

static TELL: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        "local known = redis.call('HGET', KEYS[1], ARGV[1])
        if known and cjson.decode(known).at >= tonumber(ARGV[2]) then return 0 end
        redis.call('HSET', KEYS[1], ARGV[1], ARGV[3])
        redis.call('EXPIRE', KEYS[1], ARGV[4])
        redis.call('PUBLISH', KEYS[1], ARGV[5])
        return 1",
    )
});

/// The newest news of each name, and those that Redis does not have yet.
#[derive(Default)]
struct Known {
    all: HashMap<String, News>,
    unsent: BTreeMap<String, News>,
    /// What the app wanted to be new here and no other server may know yet, and since when. `unsent` also has what
    /// Redis lost.
    untold: HashMap<String, f64>,
    /// When this server heard too late of an `Asked`. What anybody made of it before can be from old data.
    late: HashMap<String, f64>,
}

/// Another one for each change of what is in Redis (`pack` in packages/worker/store.mjs, and `News`). A server of
/// another version must not read it.
const FORMAT: &[u8] = b"1 ";

/// Milliseconds on the way to the other servers, after which what the app wanted is late.
const LATE: f64 = 1000.0;

fn now() -> f64 {
    let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    time.unwrap_or_default().as_secs_f64() * 1000.0
}

/// Gives a tag that comes late the time of now. A server that did not know it can have made pages meanwhile. They are
/// newer than the revalidation, but the data in them can be from before it.
fn renew(tag: &mut Tag, now: f64) {
    if tag.stale.is_some() {
        tag.stale = Some(now);
    }
    // One in the future is still right.
    if tag.expired.is_some_and(|expired| expired <= now) {
        tag.expired = Some(now);
    }
}

struct Connections {
    /// Hears the news. Redis ends a connection with a subscription when more than 32 MB wait for it, so it does
    /// nothing else (`client-output-buffer-limit`).
    listener: MultiplexedConnection,
    commands: MultiplexedConnection,
}

pub struct Shared {
    client: Client,
    /// What every key of this build starts with.
    prefix: String,
    /// `None` while Redis does not answer.
    link: watch::Sender<Option<MultiplexedConnection>>,
    /// Somebody waited for an answer in vain.
    doubt: Notify,
    known: Mutex<Known>,
    has_news: Notify,
    /// Whether the first try to connect is over, however it ended.
    tried: watch::Sender<bool>,
    forget: broadcast::Sender<Forget>,
    /// Different for each run of a server.
    id: String,
    workers: AtomicU64,
}

impl Shared {
    /// # Errors
    ///
    /// Returns an error when the manifest of the build cannot be read.
    pub fn new(Redis(client): Redis, name: &str, build: &Path) -> io::Result<Self> {
        // It has the time of the build and the hashes of its pages, so each build has another one.
        let manifest = std::fs::read(build.join("next-rs-manifest.json"))?;
        let hash = Sha256::new().chain_update(FORMAT).chain_update(manifest);
        let hash = hex(&hash.finalize()[..16]);
        let random = tempfile::Builder::new().rand_bytes(16).tempfile()?;
        Ok(Self {
            client,
            prefix: format!("next-rs:{name}:{hash}:"),
            link: watch::Sender::new(None),
            doubt: Notify::new(),
            known: Mutex::default(),
            has_news: Notify::new(),
            tried: watch::Sender::new(false),
            forget: broadcast::Sender::new(1024),
            id: random
                .path()
                .file_name()
                .map_or_default(|name| name.to_string_lossy().into_owned()),
            workers: AtomicU64::new(0),
        })
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn news_key(&self) -> String {
        format!("{}news", self.prefix)
    }

    /// Tells all servers that the app revalidated a tag here.
    pub fn tell_tag(&self, Change { at, tag }: &Change) {
        self.tell(What::Tag(tag.clone()), *at);
    }

    /// What an earlier run of this server knew. Redis can have something newer by now, or only something older.
    pub fn remember(&self, Change { at, tag }: &Change) {
        let (at, what) = (*at, What::Tag(tag.clone()));
        let field = what.field();
        self.hear(News { at, what }, false, &|_, _| {});
        // Perhaps Redis was away at the end of that run.
        self.known().untold.insert(field, at);
    }

    fn tell(&self, what: What, at: f64) {
        let field = what.field();
        let mut known = self.known();
        // The clock can go back, and one millisecond can have two of them. The last one is right.
        let at = match known.all.get(&field) {
            Some(last) if last.at >= at && matches!(what, What::Tag(_)) => last.at + 0.01,
            Some(last) if last.at >= at => return,
            _ => at,
        };
        match what {
            What::Tag(_) => drop(known.untold.insert(field.clone(), at)),
            // Its time can be when a slow function started.
            What::Asked(_) => drop(known.untold.insert(field.clone(), now())),
            What::Page(_) => {}
        }
        let news = News { at, what };
        known.all.insert(field.clone(), news.clone());
        known.unsent.insert(field, news);
        drop(known);
        self.has_news.notify_one();
    }

    /// Waits until the news of the others are here, or until it is clear that they do not come now.
    pub async fn all_ready(all: impl IntoIterator<Item = &Self>) {
        // Not longer, also when Redis has very many news. The visits until then count as made without Redis.
        let until = Instant::now() + CONNECT;
        for shared in all {
            let mut tried = shared.tried.subscribe();
            let news = tried.wait_for(|tried| *tried);
            if timeout_at(until, news).await.is_err() {
                shared.tried.send_replace(true);
            }
        }
    }

    /// Waits a moment until the others know what happened here last, for all apps at the same time.
    pub async fn finish_all(all: impl IntoIterator<Item = Arc<Self>>) {
        let ending = all
            .into_iter()
            .map(|shared| async move { shared.finish().await });
        ending.collect::<JoinSet<()>>().join_all().await;
    }

    async fn finish(&self) {
        let all_sent = async {
            while !self.known().unsent.is_empty() {
                sleep(Duration::from_millis(5)).await;
            }
        };
        let link = self.link.borrow().clone();
        if let Some(mut connection) = link {
            let _ = timeout(PATIENCE, all_sent).await;
            let mut end = redis::cmd("HDEL");
            end.arg(self.news_key()).arg(self.mark());
            let _ = timeout(PATIENCE, end.exec_async(&mut connection)).await;
        }
    }

    /// Stays connected to Redis. `heard` gets what other servers did, and when.
    pub async fn run(self: Arc<Self>, heard: impl Fn(&What, f64) + Send) {
        let mut is_told = false;
        loop {
            let (sender, mut pushes) = mpsc::unbounded_channel();
            let error = match self.connect(sender, &heard).await {
                Ok(connections) => {
                    self.tried.send_replace(true);
                    if std::mem::take(&mut is_told) {
                        log::info(format_args!("Redis works again"));
                    }
                    self.stay(connections, &mut pushes, &heard).await
                }
                Err(error) => error.to_string(),
            };
            self.link.send_replace(None);
            self.tried.send_replace(true);
            if !is_told {
                is_told = true;
                log::error(format_args!(
                    "Redis does not work, so the cache is not shared until it does: {error}"
                ));
            }
            sleep(AGAIN).await;
        }
    }

    async fn connect(
        &self,
        pushes: mpsc::UnboundedSender<PushInfo>,
        heard: &(impl Fn(&What, f64) + Send),
    ) -> Result<Connections, RedisError> {
        let config = AsyncConnectionConfig::new()
            .set_connection_timeout(Some(PATIENCE))
            // Of everything but the questions of workers, which do not wait as long.
            .set_response_timeout(Some(CONNECT))
            .set_push_sender(pushes);
        let open = async || {
            let open = self
                .client
                .get_multiplexed_async_connection_with_config(&config);
            let late = |_| io::Error::from(io::ErrorKind::TimedOut);
            timeout(CONNECT, open).await.map_err(late)?
        };
        let (mut listener, mut connection) = (open().await?, open().await?);
        // First this one: what comes meanwhile is in one of them or in both.
        listener.subscribe(self.news_key()).await?;
        let all = self.all_news(&mut connection).await?;
        // A server that just started made nothing yet.
        let was_away = *self.tried.borrow();
        for news in all.values() {
            self.hear(news.clone(), was_away, heard);
        }
        {
            // It can have an old copy, from before it ended, or none.
            let mut known = self.known();
            let Known {
                all: own,
                unsent,
                untold,
                ..
            } = &mut *known;
            // What an earlier run told them. After a break they can have heard of it too late.
            untold.retain(|field, _| {
                was_away || all.get(field).is_none_or(|there| there.at < own[field].at)
            });
            let missing = own
                .iter()
                .filter(|(field, news)| all.get(*field).is_none_or(|there| there.at < news.at));
            unsent.extend(missing.map(|(field, news)| (field.clone(), news.clone())));
        }
        self.leave_mark(&mut connection).await?;
        // What others made while we did not listen. An error means that there is no worker.
        let _ = self.forget.send(Forget::All);
        self.send_news(&mut connection, was_away, heard).await?;
        self.link.send_replace(Some(connection.clone()));
        Ok(Connections {
            listener,
            commands: connection,
        })
    }

    /// In their order: data before the pages that have it. In parts, as there can be very many.
    async fn all_news(
        &self,
        connection: &mut MultiplexedConnection,
    ) -> Result<BTreeMap<String, News>, RedisError> {
        let (mut all, mut cursor) = (BTreeMap::new(), 0);
        loop {
            let mut scan = redis::cmd("HSCAN");
            scan.arg(self.news_key()).arg(cursor);
            let (next, part): (u64, Vec<(String, Vec<u8>)>) =
                scan.arg("COUNT").arg(1000).query_async(connection).await?;
            // Not the marks of the servers.
            let part = part
                .into_iter()
                .filter_map(|(field, news)| Some((field, serde_json::from_slice(&news).ok()?)));
            all.extend(part);
            if next == 0 {
                return Ok(all);
            }
            cursor = next;
        }
    }

    /// Until the connection ends. Gives the reason.
    async fn stay(
        &self,
        Connections {
            mut listener,
            commands: mut connection,
        }: Connections,
        pushes: &mut mpsc::UnboundedReceiver<PushInfo>,
        heard: &(impl Fn(&What, f64) + Send),
    ) -> String {
        let mut looks = interval(LOOK);
        looks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let result = tokio::select! {
                push = pushes.recv() => match push {
                    Some(PushInfo { kind: PushKind::Message, data }) => {
                        self.receive(&data, heard);
                        Ok(())
                    }
                    Some(PushInfo { kind: PushKind::Disconnection, .. }) | None => {
                        return "the connection ended".to_owned();
                    }
                    Some(_) => Ok(()),
                },
                () = self.has_news.notified() => self.send_news(&mut connection, false, heard).await,
                () = self.doubt.notified() => self.look(&mut connection, heard).await,
                _ = looks.tick() => match self.look(&mut connection, heard).await {
                    Ok(()) => redis::cmd("PING").exec_async(&mut listener).await,
                    error => error,
                },
            };
            if let Err(error) = result {
                return error.to_string();
            }
        }
    }

    /// Asks Redis for a sign of life, and keeps the news there as long as somebody needs them.
    async fn look(
        &self,
        connection: &mut MultiplexedConnection,
        heard: &(impl Fn(&What, f64) + Send),
    ) -> Result<(), RedisError> {
        // A Redis that is full can throw them away. Then another server may already have put new ones there.
        if self.leave_mark(connection).await? {
            let mut known = self.known();
            known.unsent = known.all.clone().into_iter().collect();
        }
        self.send_news(connection, false, heard).await?;
        self.link.send_if_modified(|link| {
            let is_back = link.is_none();
            link.get_or_insert_with(|| connection.clone());
            is_back
        });
        Ok(())
    }

    fn mark(&self) -> String {
        format!("server:{}", self.id)
    }

    /// Gives whether there was none.
    async fn leave_mark(&self, connection: &mut MultiplexedConnection) -> Result<bool, RedisError> {
        let mut mark = redis::cmd("HSETNX");
        mark.arg(self.news_key()).arg(self.mark()).arg("");
        let is_new = mark.query_async(connection).await?;
        let mut keep = redis::cmd("EXPIRE");
        keep.arg(self.news_key()).arg(MOST_AGE);
        keep.exec_async(connection).await?;
        Ok(is_new)
    }

    /// The next news to send. What the app wanted and waited for Redis gets a new time, also here: this server must not
    /// take the pages of those that did not know it. A page that it made itself is made once more then.
    fn next_news(&self, was_away: bool, heard: &impl Fn(&What, f64)) -> Option<(String, News)> {
        let mut known = self.known();
        let Known {
            all,
            unsent,
            untold,
            ..
        } = &mut *known;
        let (field, news) = unsent.first_key_value()?;
        let (field, mut news) = (field.clone(), news.clone());
        let now = now();
        let told = untold.get(&field);
        if told.is_some_and(|told| was_away || now - told > LATE) {
            untold.insert(field.clone(), now);
            if let What::Tag(tag) = &mut news.what {
                renew(tag, now);
            }
            news.at = now;
            all.insert(field.clone(), news.clone());
            unsent.insert(field.clone(), news.clone());
            drop(known);
            heard(&news.what, now);
            self.forget(&news.what);
        }
        Some((field, news))
    }

    async fn send_news(
        &self,
        connection: &mut MultiplexedConnection,
        was_away: bool,
        heard: &(impl Fn(&What, f64) + Send),
    ) -> Result<(), RedisError> {
        let mut late = 0;
        while let Some((field, news)) = self.next_news(was_away, heard) {
            let mut tell = TELL.key(self.news_key());
            tell.arg(&field).arg(news.at).arg(json(&news)).arg(MOST_AGE);
            tell.arg(json(&Message::News(news.clone())));
            let _: bool = tell.invoke_async(connection).await?;
            let mut known = self.known();
            // It took too long. Then it goes again, with a new time. Not without end: a Redis can always be so slow.
            let told = known.untold.get(&field);
            if late < 3 && told.is_some_and(|told| now() - told > LATE) {
                late += 1;
                continue;
            }
            // Unless there is a newer one already.
            if known.unsent.get(&field) == Some(&news) {
                known.unsent.remove(&field);
                known.untold.remove(&field);
            }
        }
        Ok(())
    }

    fn receive(&self, data: &[Value], heard: &impl Fn(&What, f64)) {
        let [_, Value::BulkString(text)] = data else {
            return;
        };
        match serde_json::from_slice(text) {
            Ok(Message::News(news)) => {
                // Pages only after a break. With clocks that do not agree, two servers would make them in turn.
                let is_late = matches!(news.what, What::Tag(_)) && now() - news.at > LATE;
                self.hear(news, is_late, heard);
            }
            // An error means that there is no worker.
            Ok(Message::Entry { by, key }) => drop(self.forget.send(Forget::Key { by, key })),
            // Of a later version, for example.
            Err(_) => {}
        }
    }

    fn hear(&self, news: News, is_late: bool, heard: &impl Fn(&What, f64)) {
        let field = news.what.field();
        let mut known = self.known();
        // Also our own.
        if known.all.get(&field).is_some_and(|own| own.at >= news.at) {
            return;
        }
        known.unsent.remove(&field);
        known.untold.remove(&field);
        let (mut what, at) = (news.what.clone(), news.at);
        match &mut what {
            What::Tag(tag) if is_late => renew(tag, now()),
            What::Asked(_) if is_late => {
                known.late.insert(field.clone(), now());
            }
            _ => {}
        }
        known.all.insert(field, news);
        drop(known);
        heard(&what, at);
        self.forget(&what);
    }

    /// The workers ask again for a page or data. Who made it may not have reached Redis, and then no `Message::Entry`
    /// came.
    fn forget(&self, what: &What) {
        let (What::Page(key) | What::Asked(key)) = what else {
            return;
        };
        // An error means that there is no worker.
        let (by, key) = (String::new(), key.clone());
        let _ = self.forget.send(Forget::Key { by, key });
    }

    /// Answers one worker at a time, until the task is dropped. `pages` has the pages of the build.
    pub fn serve(
        self: &Arc<Self>,
        listener: UnixListener,
        pages: &Arc<HashMap<String, String>>,
    ) -> JoinHandle<()> {
        let (shared, pages) = (Arc::clone(self), Arc::clone(pages));
        tokio::spawn(log::of(log::app(), async move {
            // Dropped with this task, and then they end too.
            let mut workers = JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                let (shared, pages) = (Arc::clone(&shared), Arc::clone(&pages));
                let number = shared.workers.fetch_add(1, Ordering::Relaxed);
                let by = format!("{}-{number}", shared.id);
                workers.spawn(log::of(log::app(), async move {
                    let worker = Asker { shared, by, pages };
                    if let Err(error) = Arc::new(worker).answer_all(stream).await {
                        log::error(format_args!("the worker's cache socket: {error}"));
                    }
                }));
            }
        }))
    }
}

/// How an answer to a worker begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    /// Nothing newer is there. Or: what the worker sent is not the newest.
    No = 0,
    Yes = 1,
    /// Nobody knows.
    NoRedis = 2,
    /// Not an answer: a key to forget, or all of them without one.
    Forget = 3,
    /// Only something older is there, or nothing, and the worker has a version.
    Behind = 4,
}

/// One worker. Each frame has its length and a number in front, both with 4 bytes. `packages/worker/store.mjs`
/// is the other side.
struct Asker {
    shared: Arc<Shared>,
    by: String,
    pages: Arc<HashMap<String, String>>,
}

impl Asker {
    async fn answer_all(self: Arc<Self>, stream: UnixStream) -> io::Result<()> {
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        let mut forget = self.shared.forget.subscribe();
        let (answers, mut ready) = mpsc::channel::<Vec<u8>>(MOST_QUESTIONS);
        let slots = Arc::new(Semaphore::new(MOST_QUESTIONS));
        let mut questions = JoinSet::new();
        // Both end with this future, however it ends.
        let write = async {
            loop {
                let frame = tokio::select! {
                    Some(answer) = ready.recv() => answer,
                    change = forget.recv() => match change {
                        Ok(Forget::Key { by, .. }) if by == self.by => continue,
                        Ok(Forget::Key { key, .. }) => frame(0, Status::Forget, 0.0, key.as_bytes()),
                        // Too many to follow.
                        Ok(Forget::All) | Err(broadcast::error::RecvError::Lagged(_)) => {
                            frame(0, Status::Forget, 0.0, b"")
                        }
                        Err(broadcast::error::RecvError::Closed) => return io::Result::Ok(()),
                    },
                };
                writer.write_all(&frame).await?;
            }
        };
        let read = async {
            while let Some((number, body)) = read_frame(&mut reader).await? {
                let slot = Arc::clone(&slots).acquire_owned().await;
                let (asker, answers) = (Arc::clone(&self), answers.clone());
                questions.spawn(async move {
                    let (status, replaced, value) = asker.answer(&body).await;
                    drop(body);
                    // An error means that the worker is gone.
                    let _ = answers.send(frame(number, status, replaced, &value)).await;
                    drop(slot);
                });
                while questions.try_join_next().is_some() {}
            }
            Ok(())
        };
        tokio::select! {
            result = read => result,
            result = write => match result {
                // The worker ended.
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
                result => result,
            },
        }
    }

    /// Gives how the answer begins, when the page got a newer version than that of the build, and the value.
    async fn answer(&self, question: &[u8]) -> (Status, f64, Vec<u8>) {
        match Question::read(question) {
            Some(Question::Get { key, than }) => {
                let replaced = {
                    let known = self.shared.known();
                    let asked = What::Asked(key.to_owned()).field();
                    let late = known.late.get(&asked).copied().unwrap_or_default();
                    let news = [key, &asked].map(|field| known.all.get(field));
                    let news = news.into_iter().flatten().map(|news| news.at);
                    news.fold(late, f64::max)
                };
                let (status, value) = self.get(key, than, replaced).await;
                (status, replaced, value)
            }
            Some(Question::Put {
                key,
                at,
                age,
                value,
                is_asked,
            }) => {
                let status = match value {
                    Some(value) => self.put(key, at, age, value).await,
                    None => Status::NoRedis,
                };
                // Also when it is not in Redis: the others must not show that of the build any more.
                let is_built =
                    path_of(key).is_some_and(|path| self.pages.contains_key(&*readable(path)));
                // And what the app wanted: one that has lost Redis can make a newer one from old data meanwhile.
                if is_asked {
                    self.shared.tell(What::Asked(key.to_owned()), at);
                }
                if is_built {
                    self.shared.tell(What::Page(key.to_owned()), at);
                }
                (status, 0.0, vec![])
            }
            None => (Status::NoRedis, 0.0, vec![]),
        }
    }

    fn key(&self, key: &str) -> String {
        // A worker chooses it, with any length.
        format!("{}{}", self.shared.prefix, hex(&Sha256::digest(key)))
    }

    /// Runs `ask` with the connection. `None` when Redis does not answer in time: then nobody else waits for it
    /// until it does.
    async fn ask<T>(
        &self,
        ask: impl AsyncFnOnce(&mut MultiplexedConnection) -> Result<T, RedisError>,
    ) -> Option<T> {
        let mut connection = self.shared.link.borrow().clone()?;
        if let Ok(Ok(answer)) = timeout(PATIENCE, ask(&mut connection)).await {
            return Some(answer);
        }
        self.shared.link.send_replace(None);
        self.shared.doubt.notify_one();
        None
    }

    /// Two servers can make a version in the same millisecond, and only one of them is in Redis. So the worker gets
    /// that one also when it is as old as its own.
    async fn get(&self, key: &str, than: f64, replaced: f64) -> (Status, Vec<u8>) {
        let key = self.key(key);
        let answer = self.ask(async |connection| {
            // The time first: when Redis has only something older, its value stays there.
            let mut at = redis::cmd("HGET");
            let at: Option<f64> = at.arg(&key).arg("at").query_async(connection).await?;
            // One from before `replaced` came back with an old copy of Redis.
            if at.is_none_or(|at| at < than || at < replaced) {
                return Ok(None);
            }
            let mut value = redis::cmd("HGET");
            let value = value.arg(&key).arg("value").query_async(connection);
            value.await
        });
        match answer.await {
            Some(Some(value)) => (Status::Yes, value),
            Some(None) if than > 0.0 => (Status::Behind, vec![]),
            Some(None) => (Status::No, vec![]),
            None => (Status::NoRedis, vec![]),
        }
    }

    async fn put(&self, key: &str, at: f64, age: u32, value: &[u8]) -> Status {
        let message = json(&Message::Entry {
            by: self.by.clone(),
            key: key.to_owned(),
        });
        let mut put = PUT.key(self.key(key));
        put.key(self.shared.news_key()).arg(at).arg(value);
        put.arg(age.clamp(1, MOST_AGE)).arg(message);
        let answer = self.ask(async |connection| put.invoke_async(connection).await);
        match answer.await {
            Some(true) => Status::Yes,
            Some(false) => Status::No,
            None => Status::NoRedis,
        }
    }
}

/// The path of a page in its key: `page:/route-cache/<kind>/<hash>/$/index` (`getRouteCacheKey` in
/// `server/lib/route-cache-key.ts`).
pub fn path_of(key: &str) -> Option<&str> {
    let (_, path) = key.strip_prefix("page:")?.split_once("/$/")?;
    // With its slash.
    key.get(key.len() - path.len() - 1..)
}

/// What a worker asks. The numbers are big-endian.
#[derive(Debug, PartialEq)]
enum Question<'a> {
    /// 0, the time as `f64`, the key: the value, if it is not older.
    Get { key: &'a str, than: f64 },
    /// 1, the time as `f64`, the seconds until nobody needs it any more as `u32`, the length of the key as `u32`,
    /// the key, the value. Or 2, when the app wanted a new one. Or 3 and 4 for the same without the value, which is
    /// too large.
    Put {
        key: &'a str,
        at: f64,
        age: u32,
        value: Option<&'a [u8]>,
        is_asked: bool,
    },
}

impl<'a> Question<'a> {
    fn read(body: &'a [u8]) -> Option<Self> {
        let (kind, rest) = body.split_first()?;
        let (time, rest) = rest.split_first_chunk()?;
        let time = Some(f64::from_be_bytes(*time)).filter(|time| time.is_finite())?;
        if *kind == 0 {
            let key = std::str::from_utf8(rest).ok()?;
            return Some(Self::Get { key, than: time });
        }
        let (age, rest) = rest.split_first_chunk()?;
        let (length, rest) = rest.split_first_chunk()?;
        let (key, value) = rest.split_at_checked(u32::from_be_bytes(*length) as usize)?;
        Some(Self::Put {
            key: std::str::from_utf8(key).ok()?,
            at: time,
            age: u32::from_be_bytes(*age),
            value: matches!(kind, 1 | 2).then_some(value),
            is_asked: matches!(kind, 2 | 4),
        })
    }
}

async fn read_frame(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
) -> io::Result<Option<(u32, Vec<u8>)>> {
    let length = match reader.read_u32().await {
        Ok(length) => length as usize,
        // The worker ended.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    if length > MAX_FRAME {
        return Err(io::Error::other(format!("a message of {length} bytes")));
    }
    let number = reader.read_u32().await?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    Ok(Some((number, body)))
}

/// The length of what follows the number, the number, how the answer begins, the time, the value.
fn frame(number: u32, status: Status, replaced: f64, value: &[u8]) -> Vec<u8> {
    // Redis has no value of more than 512 MB.
    let length = u32::try_from(value.len() + 9).unwrap_or(u32::MAX);
    let mut frame = Vec::with_capacity(value.len() + 17);
    frame.extend(length.to_be_bytes());
    frame.extend(number.to_be_bytes());
    frame.push(status as u8);
    frame.extend(replaced.to_be_bytes());
    frame.extend(value);
    frame
}

fn json<T: Serialize>(value: &T) -> String {
    // Only a map with other keys than texts, or an own `Serialize`, can fail.
    serde_json::to_string(value).unwrap_or_default()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(name: &str) -> What {
        What::Tag(Tag {
            tag: name.to_owned(),
            stale: None,
            expired: Some(1.0),
        })
    }

    fn shared(build: &Path, name: &str) -> Shared {
        let redis = "redis://127.0.0.1:1".parse().expect("an address");
        Shared::new(redis, name, build).expect("a build")
    }

    #[test]
    fn cac_8_sec_1_an_error_does_not_show_the_address() {
        for bad in [
            "",
            "my-secret",
            "http://my-secret@host",
            "redis://:my-secret@host:x",
        ] {
            let error = bad.parse::<Redis>().expect_err(bad);
            assert!(!error.contains("my-secret"), "{error}");
        }
        let redis: Redis = "redis://:my-secret@host".parse().expect("an address");
        assert!(!format!("{redis:?}").contains("my-secret"));
    }

    #[tokio::test]
    async fn cac_8_an_address_with_tls_speaks_tls() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let first = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("a connection");
            stream.read_u8().await.expect("a byte")
        });
        let redis: Redis = format!("rediss://127.0.0.1:{port}")
            .parse()
            .expect("an address");
        let config = AsyncConnectionConfig::new().set_connection_timeout(Some(PATIENCE));
        let connection = redis
            .0
            .get_multiplexed_async_connection_with_config(&config);
        assert!(connection.await.is_err());
        // The first byte of a TLS handshake. A password must not go out without it.
        assert_eq!(first.await.expect("no panic"), 0x16);
    }

    /// A server hears its own news too. One step too high, and what it just made counts as old.
    #[test]
    fn cac_8_a_time_comes_back_as_it_was() {
        for step in 0..1000 {
            let at = 1_798_412_247_664.0 + f64::from(step) / 997.0;
            let text = serde_json::to_string(&News { at, what: tag("a") }).expect("a text");
            let news: News = serde_json::from_str(&text).expect("news");
            assert_eq!(news.at.to_bits(), at.to_bits(), "{text}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cac_8_many_apps_wait_for_redis_no_longer_than_one() {
        let build = tempfile::tempdir().expect("a folder");
        std::fs::write(build.path().join("next-rs-manifest.json"), "{}").expect("writes");
        let all = ["a", "b", "c"].map(|name| shared(build.path(), name));
        let start = tokio::time::Instant::now();
        Shared::all_ready(&all).await;
        assert_eq!(start.elapsed(), CONNECT);
        assert!(all.iter().all(|shared| *shared.tried.borrow()));
    }

    #[test]
    fn cac_8_each_app_and_each_build_has_its_own_keys() {
        let (one, two) = (tempfile::tempdir(), tempfile::tempdir());
        let (one, two) = (one.expect("a folder"), two.expect("a folder"));
        for (folder, text) in [(&one, "1"), (&two, "2")] {
            std::fs::write(folder.path().join("next-rs-manifest.json"), text).expect("writes");
        }
        let prefix = |folder: &tempfile::TempDir, name| shared(folder.path(), name).prefix;
        let first = prefix(&one, "shop");
        assert_eq!(first, prefix(&one, "shop"));
        assert_ne!(first, prefix(&two, "shop"));
        assert_ne!(first, prefix(&one, "blog"));
    }

    #[test]
    fn cac_8_the_newest_news_win() {
        let build = tempfile::tempdir().expect("a folder");
        std::fs::write(build.path().join("next-rs-manifest.json"), "{}").expect("writes");
        let shared = shared(build.path(), "");
        let heard = Mutex::new(vec![]);
        let hear = |at, what| {
            let note = |what: &What, _| heard.lock().expect("a list").push(what.field());
            shared.hear(News { at, what }, false, &note);
        };
        hear(5.0, tag("a"));
        hear(4.0, tag("a"));
        hear(5.0, tag("a"));
        hear(5.0, What::Page("page:a".to_owned()));
        hear(6.0, tag("a"));
        assert_eq!(*heard.lock().expect("a list"), ["tag:a", "page:a", "tag:a"]);
        // Our own ones come last, whatever our clock says. Those of the others do not go out again.
        shared.tell(tag("a"), 1.0);
        let known = shared.known();
        assert!(known.all["tag:a"].at > 6.0);
        assert_eq!(known.unsent.keys().collect::<Vec<_>>(), ["tag:a"]);
    }

    #[test]
    fn cac_8_a_tag_that_comes_late_also_counts_for_what_was_made_meanwhile() {
        let build = tempfile::tempdir().expect("a folder");
        std::fs::write(build.path().join("next-rs-manifest.json"), "{}").expect("writes");
        let shared = shared(build.path(), "");
        let heard = Mutex::new(vec![]);
        let note = |what: &What, at| heard.lock().expect("a list").push((what.clone(), at));
        let started = now();
        for (at, is_late) in [(1.0, false), (2.0, true)] {
            let what = tag("a");
            shared.hear(News { at, what }, is_late, &note);
        }
        // Ours waited for Redis.
        shared.tell(tag("b"), 3.0);
        let (field, news) = shared.next_news(false, &note).expect("news");
        assert_eq!((field.as_str(), news.at >= started), ("tag:b", true));
        let time = |(what, _): &(What, f64)| match what {
            What::Tag(tag) => tag.expired.expect("a time"),
            What::Page(_) | What::Asked(_) => 0.0,
        };
        let heard = heard.lock().expect("a list");
        assert_eq!((heard[0].clone(), heard[1].1), ((tag("a"), 1.0), 2.0));
        assert!(heard.len() == 3 && heard[1..].iter().all(|one| time(one) >= started));
        // What Redis lost keeps its time: everybody knows it.
        let mut known = shared.known();
        known.unsent = known.all.clone().into_iter().collect();
        drop(known);
        assert_eq!(shared.next_news(false, &|_, _| {}).expect("news").1.at, 2.0);
    }

    #[test]
    fn cac_8_the_path_of_a_page() {
        let of = |path: &str| format!("page:/route-cache/PAGES/0a/${path}");
        assert_eq!(path_of(&of("/index")), Some("/index"));
        assert_eq!(path_of(&of("/a/$/b")), Some("/a/$/b"));
        assert_eq!(path_of("fetch:0a"), None);
        assert_eq!(path_of("value:/$/a"), None);
    }

    #[test]
    fn cac_8_a_question_that_is_cut_is_not_read() {
        let mut put = vec![1];
        put.extend(7f64.to_be_bytes());
        put.extend(60u32.to_be_bytes());
        put.extend(3u32.to_be_bytes());
        put.extend(b"keyvalue");
        let expected = Question::Put {
            key: "key",
            at: 7.0,
            age: 60,
            value: Some(b"value"),
            is_asked: false,
        };
        assert_eq!(Question::read(&put), Some(expected));
        for length in 0..20 {
            assert_eq!(Question::read(&put[..length]), None, "{length}");
        }
    }
}
