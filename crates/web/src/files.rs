//! Spaces, files, pictures, uploads and downloads.

use super::*;

// ----- Spaces and files ------------------------------------------------------------------------

pub(crate) async fn spaces(ctx: Ctx) -> Json<Vec<amana_node::SpaceSummary>> {
    Json(ctx.node.spaces())
}

#[derive(Deserialize)]
pub(crate) struct NewSpace {
    name: String,
}

pub(crate) async fn create_space(
    ctx: Ctx,
    Json(body): Json<NewSpace>,
) -> ApiResult<amana_node::SpaceSummary> {
    let node = ctx.node.clone();
    node_call(move || node.create_space(body.name.trim())).await
}

#[derive(Deserialize)]
pub(crate) struct Target {
    space: String,
    #[serde(default)]
    path: String,
}

pub(crate) async fn list_files(
    ctx: Ctx,
    Query(t): Query<Target>,
) -> ApiResult<Vec<amana_node::EntryDto>> {
    let node = ctx.node.clone();
    node_call(move || node.list(&t.space, &t.path)).await
}

/// The last list of pictures made for each space, with the number of the version it was made at:
/// a walk of the whole tree and of every sheet is seconds on a big library, and the list cannot
/// change without a new version (the thumbnails and their descriptions are versions too).
type PhotoLists =
    std::collections::HashMap<(String, String), (Option<u64>, Vec<amana_photos::Photo>)>;
static PHOTO_LISTS: std::sync::LazyLock<std::sync::Mutex<PhotoLists>> =
    std::sync::LazyLock::new(Default::default);

fn photo_list(
    node: &amana_node::Node,
    space: &str,
) -> Result<Vec<amana_photos::Photo>, amana_node::NodeError> {
    let key = (node.identity_id_string(), space.to_string());
    let seq = node.latest_seq(space)?;
    let lock = || PHOTO_LISTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, list)) = lock().get(&key) {
        if *at == seq {
            return Ok(list.clone());
        }
    }
    let list = amana_photos::list_photos(node, space)?;
    lock().insert(key, (seq, list.clone()));
    Ok(list)
}

pub(crate) async fn photos(
    ctx: Ctx,
    Query(t): Query<Target>,
) -> ApiResult<Vec<amana_photos::Photo>> {
    let node = ctx.node.clone();
    node_call(move || photo_list(&node, &t.space)).await
}

/// Where the video of a motion photo starts in its file, if the file is one (`{"start": null}`
/// when it is not): the player is then given the file from there (`/api/files/stream?from=`).
pub(crate) async fn photo_motion(
    ctx: Ctx,
    Query(t): Query<Target>,
) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || {
        let (dir, name) = t.path.rsplit_once('/').unwrap_or(("", t.path.as_str()));
        let size = node
            .list_detailed(&t.space, dir)?
            .into_iter()
            .find(|e| !e.is_dir && e.name == name)
            .and_then(|e| e.size)
            .unwrap_or(0);
        let mut head = Vec::new();
        let want = (amana_photos::motion::HEAD as u64).min(size);
        node.read_range(&t.space, &t.path, 0, want, &mut head)?;
        let start = amana_photos::motion::video_start(&head, size);
        let mut first = Vec::new();
        let start = match start {
            Some(at) => {
                node.read_range(&t.space, &t.path, at, 8, &mut first)?;
                amana_photos::motion::is_mp4(&first).then_some(at)
            }
            None => None,
        };
        Ok(serde_json::json!({ "start": start }))
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct PlaceQuery {
    lat: f64,
    lon: f64,
}

/// The name of the city nearest to a position, from the list the node carries (nothing is asked
/// of any service): `{"city": "Montrouge", "country": "FR", "metro": "Paris"}`, `null` when no city
/// is near.
pub(crate) async fn photo_place(Query(q): Query<PlaceQuery>) -> Json<serde_json::Value> {
    Json(match amana_node::geo::near(q.lat, q.lon) {
        Some((city, big)) => serde_json::json!({
            "city": city.name, "country": city.cc, "metro": big.map(|b| b.name.clone()),
        }),
        None => serde_json::Value::Null,
    })
}

#[derive(Deserialize)]
pub(crate) struct ThumbnailQuery {
    space: String,
    hash: String,
}

/// The thumbnail of a picture, by the hash of its content. Not kept by the browser: the picture
/// is as private as the rest of the space.
pub(crate) async fn photo_thumbnail(
    ctx: Ctx,
    Query(q): Query<ThumbnailQuery>,
) -> Result<Response, ApiError> {
    let node = ctx.node.clone();
    // Through the bounded threads like every other call: a grid asks for hundreds of thumbnails at
    // once, each one a read of a sheet on the disk.
    let bytes = on_thread(move || amana_photos::read_thumbnail(&node, &q.space, &q.hash))
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "not_found", "no thumbnail"))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

/// How many versions the history of a space gives when not asked for more or fewer.
const HISTORY_DEFAULT: usize = 500;

#[derive(Deserialize)]
pub(crate) struct HistoryQuery {
    space: String,
    /// How many of the newest versions (the answer is oldest first, as the whole history is).
    limit: Option<usize>,
}

/// The newest versions of a space: a photo backup has tens of thousands of them, which are not
/// all wanted at once.
pub(crate) async fn history(
    ctx: Ctx,
    Query(q): Query<HistoryQuery>,
) -> ApiResult<Vec<amana_node::VersionDto>> {
    let node = ctx.node.clone();
    let limit = q.limit.unwrap_or(HISTORY_DEFAULT);
    node_call(move || {
        let mut versions = node.history(&q.space)?;
        let skip = versions.len().saturating_sub(limit);
        versions.drain(..skip);
        Ok(versions)
    })
    .await
}

pub(crate) async fn remove_file(ctx: Ctx, Query(t): Query<Target>) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.remove(&t.space, &t.path).map(|()| json!({}))).await
}

pub(crate) async fn mkdir(ctx: Ctx, Json(t): Json<Target>) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.make_dir(&t.space, &t.path).map(|()| json!({}))).await
}

#[derive(Deserialize)]
pub(crate) struct Move {
    space: String,
    from: String,
    to: String,
}

pub(crate) async fn mv(ctx: Ctx, Json(m): Json<Move>) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.rename(&m.space, &m.from, &m.to).map(|()| json!({}))).await
}

/// A blocking `Read` over the body of a request, fed by an async task.
pub(crate) struct BodyReader {
    chunks: mpsc::Receiver<io::Result<Bytes>>,
    current: Bytes,
}

impl Read for BodyReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.current.is_empty() {
            match self.chunks.blocking_recv() {
                Some(chunk) => self.current = chunk?,
                None => return Ok(0),
            }
        }
        let n = out.len().min(self.current.len());
        out[..n].copy_from_slice(&self.current.split_to(n));
        Ok(n)
    }
}

/// The body of a request as a blocking reader, fed by a task that pumps its chunks.
fn body_reader(body: Body) -> BodyReader {
    let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(4);
    tokio::spawn(async move {
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            if tx.send(chunk.map_err(io::Error::other)).await.is_err() {
                break;
            }
        }
    });
    BodyReader {
        chunks: rx,
        current: Bytes::new(),
    }
}

pub(crate) async fn upload(
    ctx: Ctx,
    Query(t): Query<Target>,
    body: Body,
) -> ApiResult<amana_node::FileSummary> {
    let reader = body_reader(body);
    let node = ctx.node.clone();
    // Only owned spaces accept writes, so this never waits for the network.
    node_call(move || node.add_file(&t.space, &t.path, reader)).await
}

/// A file of an [`upload_many`] body: where it goes, and how many bytes it has.
#[derive(Deserialize)]
struct ManyFile {
    path: String,
    size: u64,
}

/// The longest list of files an [`upload_many`] body may start with.
const MANY_LIST_LIMIT: usize = 4 << 20;

/// Several files in **one** version of the space (a browser that drops a folder of photos would
/// otherwise make a version for each). The body is the length of the list (4 bytes, big endian),
/// the list as JSON (`[{"path": "a/b.jpg", "size": 123}, …]`), then the contents of the files one
/// after the other, in the order listed. All or nothing.
pub(crate) async fn upload_many(
    ctx: Ctx,
    Query(t): Query<Target>,
    body: Body,
) -> ApiResult<Vec<amana_node::FileSummary>> {
    let mut reader = body_reader(body);
    let node = ctx.node.clone();
    node_call(move || {
        let mut len = [0u8; 4];
        reader
            .read_exact(&mut len)
            .map_err(|e| amana_node::NodeError::Invalid(format!("no list of files: {e}")))?;
        let len = u32::from_be_bytes(len) as usize;
        if len > MANY_LIST_LIMIT {
            return Err(amana_node::NodeError::Invalid(
                "the list of files is too long".into(),
            ));
        }
        let mut list = vec![0u8; len];
        reader.read_exact(&mut list).map_err(|e| {
            amana_node::NodeError::Invalid(format!("the list of files ends early: {e}"))
        })?;
        let files: Vec<ManyFile> = serde_json::from_slice(&list)
            .map_err(|e| amana_node::NodeError::Invalid(format!("the list of files: {e}")))?;
        let files = files.into_iter().map(|f| (f.path, f.size)).collect();
        node.add_files_from(&t.space, files, &mut reader)
    })
    .await
}

pub(crate) enum Piece {
    Data(Bytes),
    Failed(ApiError),
}

/// A `Write` that hands what it receives to the response body.
pub(crate) struct BodyWriter(mpsc::Sender<Piece>);

impl Write for BodyWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0
            .blocking_send(Piece::Data(Bytes::copy_from_slice(data)))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "client gone"))?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The name a download is saved under: the last path component, safe in a header.
pub(crate) fn download_name(path: &str) -> String {
    let name: String = path
        .rsplit('/')
        .next()
        .unwrap_or("file")
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '"' | '\\' | ';') {
                '_'
            } else {
                c
            }
        })
        .collect();
    if name.is_empty() {
        "file".into()
    } else {
        name
    }
}

/// Downloads that run at once.
const MAX_DOWNLOADS: usize = 4;
static DOWNLOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_DOWNLOADS);

/// A video (or any file) to be played where it is, in pieces: the browser asks for the part it
/// needs (`Range`), the end of the file for its index, then where the viewer jumps to, and the node
/// reads only the chunks that hold it. Without ranges a browser would have to download the whole
/// film before playing it, and some (Safari) refuse to play it at all.
#[derive(Deserialize)]
pub(crate) struct StreamTarget {
    space: String,
    path: String,
    /// Where the part to play starts in the file (default: the whole file).
    #[serde(default)]
    from: u64,
}

pub(crate) async fn stream(
    ctx: Ctx,
    headers: HeaderMap,
    Query(t): Query<StreamTarget>,
) -> Result<Response, ApiError> {
    let from = t.from;
    let t = Target {
        space: t.space,
        path: t.path,
    };
    let node = ctx.node.clone();
    let (space, path) = (t.space.clone(), t.path.clone());
    let size = {
        let node = node.clone();
        let (space, path) = (space.clone(), path.clone());
        on_thread(move || {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
            let entries = node.list_detailed(&space, dir)?;
            Ok::<_, amana_node::NodeError>(
                entries
                    .into_iter()
                    .find(|e| !e.is_dir && e.name == name)
                    .and_then(|e| e.size),
            )
        })
        .await?
        .map_err(ApiError::from)?
    }
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such file"))?;
    // `from`: the file is taken to start there (the video of a motion photo is the end of it).
    if from >= size && from > 0 {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such part",
        ));
    }
    let size = size - from;
    let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let Some((start, len, partial)) = amana_node::media::byte_range(asked, size) else {
        return Ok((
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(header::CONTENT_RANGE, format!("bytes */{size}"))],
        )
            .into_response());
    };

    let (tx, mut rx) = mpsc::channel::<Piece>(4);
    let permit = DOWNLOADS
        .acquire()
        .await
        .map_err(|_| ApiError::internal())?;
    let name = if from > 0 {
        "motion.mp4".to_string()
    } else {
        path.clone()
    };
    std::thread::Builder::new()
        .name("amana-web-stream".into())
        .spawn(move || {
            let _permit = permit;
            let mut writer = BodyWriter(tx.clone());
            if len > 0 {
                if let Err(error) = node.read_range(&space, &path, from + start, len, &mut writer) {
                    let _ = tx.blocking_send(Piece::Failed(error.into()));
                }
            }
        })
        .map_err(|e| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                e.to_string(),
            )
        })?;
    let first = match rx.recv().await {
        Some(Piece::Failed(error)) => return Err(error),
        Some(Piece::Data(bytes)) => Some(bytes),
        None => None,
    };
    let rest = futures_util::stream::unfold(rx, |mut rx| async move {
        match rx.recv().await {
            Some(Piece::Data(bytes)) => Some((Ok::<_, io::Error>(bytes), rx)),
            Some(Piece::Failed(error)) => Some((Err(io::Error::other(error.message)), rx)),
            None => None,
        }
    });
    let head = futures_util::stream::iter(first.map(Ok::<_, io::Error>));
    let mut response = (
        if partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        },
        [
            (
                header::CONTENT_TYPE,
                amana_node::media::video_type(&name).to_string(),
            ),
            (header::ACCEPT_RANGES, "bytes".to_string()),
            (header::CONTENT_LENGTH, len.to_string()),
            (header::CACHE_CONTROL, "private, no-store".to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::CONTENT_DISPOSITION, "inline".to_string()),
        ],
        Body::from_stream(head.chain(rest)),
    )
        .into_response();
    if partial {
        response.headers_mut().insert(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{size}", start + len - 1)
                .parse()
                .map_err(|_| ApiError::internal())?,
        );
    }
    Ok(response)
}

pub(crate) async fn download(ctx: Ctx, Query(t): Query<Target>) -> Result<Response, ApiError> {
    let (tx, mut rx) = mpsc::channel::<Piece>(4);
    let node = ctx.node.clone();
    let (space, path) = (t.space.clone(), t.path.clone());
    // A download holds a thread, and the pieces waiting for the client, for as long as the client
    // takes: a few at a time, the others wait.
    let permit = DOWNLOADS
        .acquire()
        .await
        .map_err(|_| ApiError::internal())?;
    std::thread::Builder::new()
        .name("amana-web-download".into())
        .spawn(move || {
            let _permit = permit;
            let mut writer = BodyWriter(tx.clone());
            if let Err(error) = node.read_file(&space, &path, &mut writer) {
                let _ = tx.blocking_send(Piece::Failed(error.into()));
            }
        })
        .map_err(|e| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                e.to_string(),
            )
        })?;
    // The first piece tells whether the file can be read at all: report an error properly
    // instead of a body that stops half-way.
    let first = match rx.recv().await {
        Some(Piece::Failed(error)) => return Err(error),
        Some(Piece::Data(bytes)) => Some(bytes),
        None => None,
    };
    let rest = futures_util::stream::unfold(rx, |mut rx| async move {
        match rx.recv().await {
            Some(Piece::Data(bytes)) => Some((Ok::<_, io::Error>(bytes), rx)),
            Some(Piece::Failed(error)) => Some((Err(io::Error::other(error.message)), rx)),
            None => None,
        }
    });
    let head = futures_util::stream::iter(first.map(Ok::<_, io::Error>));
    let disposition = format!("attachment; filename=\"{}\"", download_name(&t.path));
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_DISPOSITION, disposition),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        ],
        Body::from_stream(head.chain(rest)),
    )
        .into_response())
}
