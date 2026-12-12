//! Thumbnails of what the node does not decode itself: videos, and pictures in HEIC, AVIF or TIFF.
//!
//! They are made by `ffmpeg`, a separate program (found in the `PATH`, or named by
//! `AMANA_FFMPEG`), for three reasons: decoding these formats takes libraries the node does not
//! carry; a program of its own can be watched, limited in time and memory and stopped, which a
//! decoder inside the node cannot; and what it reads is not trusted.
//!
//! The program has to read a file, and the originals are not files: they are encrypted chunks.
//! The node serves the original to it on a local address, by ranges: for a video whose index is at
//! the end, only the end and the first seconds are read, not the whole film.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};

use amana_node::{media::Media, Node};

use crate::{meta::Meta, thumb, Failure};

/// A program that takes longer than this is stopped.
const TIMEOUT: Duration = Duration::from_secs(90);
/// A program that holds more memory than this is stopped: what the biggest job may ask of the node.
fn memory_limit() -> u64 {
    // At least what a 12 MP HEIC was measured to take.
    (crate::gate::largest() as u64).max(256 << 20)
}
/// What it may write: a thumbnail is a few kilobytes.
const MAX_OUTPUT: u64 = 16 << 20;
/// What the budget is asked for a job: the program's own memory (measured: 44 MB for a 4K video,
/// 90 to 175 MB for a 12 MP HEIC).
const VIDEO_COST: usize = 96 << 20;
const IMAGE_COST: usize = 192 << 20;
/// The description of a picture is read from the file when it is no bigger than this.
const DESCRIBED_UP_TO: u64 = 64 << 20;

/// The programs, if there are any.
struct Tools {
    ffmpeg: PathBuf,
    ffprobe: Option<PathBuf>,
}

fn tools() -> Option<&'static Tools> {
    static TOOLS: OnceLock<Option<Tools>> = OnceLock::new();
    TOOLS
        .get_or_init(|| {
            let found = locate();
            match &found {
                Some(t) => tracing::info!("thumbnails of videos and HEIC: {}", t.ffmpeg.display()),
                None => tracing::warn!(
                    "ffmpeg not found (put it in the PATH or set AMANA_FFMPEG): no thumbnails for \
                     videos, HEIC, AVIF or TIFF"
                ),
            }
            found
        })
        .as_ref()
}

/// Can videos and the pictures that need it get a thumbnail on this node?
pub(crate) fn available() -> bool {
    tools().is_some()
}

fn locate() -> Option<Tools> {
    let named = std::env::var_os("AMANA_FFMPEG").map(PathBuf::from);
    let ffmpeg = named.or_else(|| in_path("ffmpeg"))?;
    // It has to run.
    let runs = Command::new(&ffmpeg)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !runs {
        return None;
    }
    let sibling = ffmpeg.with_file_name(if cfg!(windows) {
        "ffprobe.exe"
    } else {
        "ffprobe"
    });
    let ffprobe = sibling
        .is_file()
        .then_some(sibling)
        .or_else(|| in_path("ffprobe"));
    Some(Tools { ffmpeg, ffprobe })
}

fn in_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .find(|p| p.is_file())
}

/// The thumbnail (JPEG) and the description of a video or of a picture that needs `ffmpeg`.
pub(crate) fn thumbnail(
    node: &Arc<Node>,
    space: &str,
    path: &str,
    size: u64,
    media: Media,
) -> Result<(Vec<u8>, Meta), Failure> {
    let tools = tools().ok_or_else(|| Failure::of_reading("ffmpeg is not installed"))?;
    let video = media == Media::Video;
    let _memory =
        amana_shared_kernel::memory::reserve(if video { VIDEO_COST } else { IMAGE_COST } as u64);

    let server = Server::start(node.clone(), space, path, size).map_err(Failure::of_reading)?;
    let url = server.url();

    let image = if video {
        // The first key frame after a second: the very first is often black. Shorter films, or
        // ones without a key frame so late, give it from the start.
        let attempts: [&[&str]; 3] = [
            &["-skip_frame", "nokey", "-ss", "1"],
            &["-skip_frame", "nokey"],
            &[],
        ];
        attempts
            .iter()
            .find_map(|input| frame(tools, &url, input, "-vf").ok())
            .ok_or_else(|| Failure::of_file("no picture could be taken from the video"))?
    } else {
        frame(tools, &url, &[], "-filter_complex").map_err(Failure::of_file)?
    };
    // What ffmpeg gives is upright (it applies the rotation the file asks for) and fits the square.
    let mut description = if video {
        probe(tools, &url).unwrap_or_default()
    } else if size <= DESCRIBED_UP_TO {
        let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        node.read_file(space, path, &mut bytes)
            .map_err(Failure::of_reading)?;
        crate::meta::read(&bytes).1
    } else {
        Meta::default()
    };
    drop(server);
    if description.width == 0 || description.height == 0 {
        // The size of the picture is not known (no probe): the thumbnail's is the best there is.
        description.width = image.width();
        description.height = image.height();
    }
    description.video = video;
    Ok((
        thumb::finish(image, 1).map_err(Failure::of_file)?,
        description,
    ))
}

/// One picture from `url`: `filter_flag` is how the scaling is given (`-vf`, or `-filter_complex`
/// for the pictures made of tiles, which `-vf` cannot be used with).
fn frame(
    tools: &Tools,
    url: &str,
    input: &[&str],
    filter_flag: &str,
) -> Result<image::DynamicImage, String> {
    let side = thumb::SIDE;
    let scale =
        format!("scale=w='min({side},iw)':h='min({side},ih)':force_original_aspect_ratio=decrease");
    let mut command = gentle(&tools.ffmpeg);
    command
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-threads",
            "1",
        ])
        // Only what the server gives: no other file, no other address.
        .args(["-protocol_whitelist", "http,tcp"])
        .args(input)
        .args(["-i", url, "-an", "-sn", "-dn", "-frames:v", "1"])
        .args([filter_flag, &scale])
        .args(["-f", "image2pipe", "-vcodec", "png", "-"]);
    let png = run(command)?;
    if png.is_empty() {
        return Err("no picture".into());
    }
    image::load_from_memory_with_format(&png, image::ImageFormat::Png).map_err(|e| e.to_string())
}

/// Duration, date, place and size of a video.
fn probe(tools: &Tools, url: &str) -> Result<Meta, String> {
    let ffprobe = tools.ffprobe.as_ref().ok_or("no ffprobe")?;
    let mut command = gentle(ffprobe);
    command
        .args(["-v", "error", "-protocol_whitelist", "http,tcp"])
        .args([
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            url,
        ]);
    let json = run(command)?;
    parse_probe(&String::from_utf8_lossy(&json))
}

/// What `ffprobe -print_format json` says, as the description of a video.
fn parse_probe(json: &str) -> Result<Meta, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let mut meta = Meta::default();
    let stream = v["streams"]
        .as_array()
        .and_then(|all| all.iter().find(|s| s["codec_type"] == "video"));
    if let Some(s) = stream {
        let (w, h) = (
            s["width"].as_u64().unwrap_or(0) as u32,
            s["height"].as_u64().unwrap_or(0) as u32,
        );
        // The turn the file asks for: from a side data (new files) or a tag (old ones).
        let turn = s["side_data_list"]
            .as_array()
            .and_then(|l| l.iter().find_map(|d| d["rotation"].as_f64()))
            .or_else(|| s["tags"]["rotate"].as_str().and_then(|r| r.parse().ok()))
            .unwrap_or(0.0);
        let sideways = (turn.rem_euclid(180.0) - 90.0).abs() < 1.0;
        (meta.width, meta.height) = if sideways { (h, w) } else { (w, h) };
    }
    let format = &v["format"];
    meta.duration = format["duration"]
        .as_str()
        .and_then(|d| d.parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d >= 0.0)
        .map(|d| d.round() as u32);
    let tag = |name: &str| {
        format["tags"][name]
            .as_str()
            .or_else(|| stream.and_then(|s| s["tags"][name].as_str()))
            .map(str::to_string)
    };
    meta.taken = tag("creation_time").and_then(|t| creation_time(&t));
    meta.gps = tag("location")
        .or_else(|| tag("com.apple.quicktime.location.ISO6709"))
        .and_then(|l| iso6709(&l));
    meta.camera = tag("com.apple.quicktime.model").or_else(|| tag("com.android.model"));
    Ok(meta)
}

/// `2024-07-14T13:03:22.000000Z` → `2024-07-14T13:03:22` (the time is UTC: the video does not
/// say where it was made, and this is only used to place it in its month).
fn creation_time(t: &str) -> Option<String> {
    let head = t.get(..19)?;
    let b = head.as_bytes();
    let ok = b[4] == b'-' && b[7] == b'-' && b[10] == b'T' && b[13] == b':' && b[16] == b':';
    (ok && !head.starts_with("0000") && !head.starts_with("1970-01-01")).then(|| head.to_string())
}

/// `+48.8583+002.2945+035.000/` → (48.8583, 2.2945).
fn iso6709(l: &str) -> Option<(f64, f64)> {
    let l = l.trim().trim_end_matches('/');
    // A number is a sign and its digits: split before each sign.
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, c) in l.char_indices() {
        if i > 0 && (c == '+' || c == '-') {
            parts.push(&l[start..i]);
            start = i;
        }
    }
    parts.push(&l[start..]);
    let lat: f64 = parts.first()?.parse().ok()?;
    let lon: f64 = parts.get(1)?.parse().ok()?;
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) && (lat, lon) != (0.0, 0.0))
        .then_some((lat, lon))
}

// ----- Running a program -------------------------------------------------------------------

/// A command for a program that gives way to the node: a film's decoding uses a processor to the
/// full, and the node, on a small machine, has other things to do.
fn gentle(program: &std::path::Path) -> Command {
    match in_path("nice").filter(|_| cfg!(unix)) {
        Some(nice) => {
            let mut command = Command::new(nice);
            command.args(["-n", "10"]).arg(program);
            command
        }
        None => Command::new(program),
    }
}

/// Runs a program and returns what it writes, stopping it if it takes too long or too much
/// memory.
fn run(mut command: Command) -> Result<Vec<u8>, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().ok_or("no output")?;
    let mut stderr = child.stderr.take().ok_or("no output")?;
    let out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(MAX_OUTPUT).read_to_end(&mut buf);
        buf
    });
    let err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stderr).take(4096).read_to_end(&mut buf);
        buf
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if started.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err("stopped: it took too long".into());
        }
        if resident(child.id()).is_some_and(|bytes| bytes > memory_limit()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("stopped: it took too much memory".into());
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    if !status.success() {
        let text = String::from_utf8_lossy(&err);
        return Err(format!(
            "{status}: {}",
            text.lines().last().unwrap_or("no message")
        ));
    }
    Ok(out)
}

/// The memory a process holds, in bytes, if the system says.
fn resident(pid: u32) -> Option<u64> {
    if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
        let kb = status
            .lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?;
        return Some(kb * 1024);
    }
    // No /proc (macOS): ask `ps`.
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .ok()
        .map(|kb| kb * 1024)
}

// ----- Serving the original -----------------------------------------------------------------

/// The original, on `127.0.0.1`, by ranges, for as long as it lives. The address has a secret in it
/// and only this file is served.
struct Server {
    port: u16,
    token: String,
    extension: String,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Original {
    node: Arc<Node>,
    space: String,
    path: String,
    size: u64,
}

impl Server {
    fn start(node: Arc<Node>, space: &str, path: &str, size: u64) -> Result<Self, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token: String = amana_crypto::random_bytes::<16>()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        // The extension helps the program recognise the format: letters and digits only.
        let extension: String = path
            .rsplit_once('.')
            .map(|(_, e)| {
                e.chars()
                    .filter(char::is_ascii_alphanumeric)
                    .take(8)
                    .collect()
            })
            .unwrap_or_default();
        let stop = Arc::new(AtomicBool::new(false));
        let original = Arc::new(Original {
            node,
            space: space.to_string(),
            path: path.to_string(),
            size,
        });
        let expected = format!("/{token}.{extension}");
        let thread = {
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("amana-original".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let (original, expected) = (original.clone(), expected.clone());
                                std::thread::spawn(move || {
                                    let _ = answer(stream, &original, &expected);
                                });
                            }
                            Err(_) => std::thread::sleep(Duration::from_millis(10)),
                        }
                    }
                })
                .map_err(|e| e.to_string())?
        };
        Ok(Self {
            port,
            token,
            extension,
            stop,
            thread: Some(thread),
        })
    }

    fn url(&self) -> String {
        format!(
            "http://127.0.0.1:{}/{}.{}",
            self.port, self.token, self.extension
        )
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn answer(mut stream: TcpStream, original: &Original, expected: &str) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    stream.set_write_timeout(Some(Duration::from_secs(60)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut words = line.split_whitespace();
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let mut range = None;
    for _ in 0..64 {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("range") {
                range = Some(value.trim().to_string());
            }
        }
    }
    if target != expected {
        return stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
    }
    if method != "GET" && method != "HEAD" {
        return stream.write_all(
            b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
    }
    let size = original.size;
    let Some((start, len, partial)) = amana_node::media::byte_range(range.as_deref(), size) else {
        return stream.write_all(
            format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{size}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        );
    };
    let head = if partial {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{size}\r\n",
            start + len - 1
        )
    } else {
        "HTTP/1.1 200 OK\r\n".to_string()
    };
    stream.write_all(
        format!(
            "{head}Accept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    )?;
    if method == "GET" && len > 0 {
        // Straight to the socket, a chunk at a time. The program closing the connection (it has
        // what it wanted) stops the reading.
        let _ = original
            .node
            .read_range(&original.space, &original.path, start, len, &mut stream);
    }
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_description_of_a_video_comes_from_what_ffprobe_says() {
        let json = r#"{
          "streams": [
            {"codec_type": "audio"},
            {"codec_type": "video", "width": 1920, "height": 1080,
             "side_data_list": [{"rotation": -90}]}
          ],
          "format": {"duration": "12.6", "tags": {
            "creation_time": "2024-07-14T13:03:22.000000Z",
            "location": "+48.8583+002.2945+035.000/"}}
        }"#;
        let meta = parse_probe(json).unwrap();
        assert_eq!(
            (meta.width, meta.height),
            (1080, 1920),
            "turned on its side"
        );
        assert_eq!(meta.duration, Some(13));
        assert_eq!(meta.taken.as_deref(), Some("2024-07-14T13:03:22"));
        assert_eq!(meta.gps, Some((48.8583, 2.2945)));
    }

    #[test]
    fn a_video_without_tags_has_only_its_size() {
        let meta = parse_probe(
            r#"{"streams":[{"codec_type":"video","width":640,"height":360}],"format":{}}"#,
        )
        .unwrap();
        assert_eq!(
            (meta.width, meta.height, meta.taken, meta.gps),
            (640, 360, None, None)
        );
    }

    #[test]
    fn places_are_read_with_their_signs() {
        assert_eq!(iso6709("-33.8688+151.2093/"), Some((-33.8688, 151.2093)));
        assert_eq!(
            iso6709("+00.0000+000.0000/"),
            None,
            "nowhere is not a place"
        );
        assert_eq!(iso6709("+95.0+010.0/"), None);
        assert_eq!(iso6709("nonsense"), None);
    }

    #[test]
    fn dates_of_a_video_are_kept_only_when_they_mean_something() {
        assert_eq!(
            creation_time("2023-01-02T03:04:05.000000Z").as_deref(),
            Some("2023-01-02T03:04:05")
        );
        assert_eq!(creation_time("1970-01-01T00:00:00.000000Z"), None);
        assert_eq!(creation_time("garbage"), None);
    }
}
