//! Which files are pictures and videos, by their extension: one list for the node and for what
//! makes thumbnails.

/// How a file with a thumbnail is turned into one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Media {
    /// A picture the node decodes itself.
    Picture,
    /// A picture that needs another program (HEIC, AVIF, TIFF…).
    Converted,
    /// A video: a frame of it is the thumbnail.
    Video,
}

const PICTURES: [&str; 6] = ["jpg", "jpeg", "png", "gif", "webp", "bmp"];
const CONVERTED: [&str; 6] = ["heic", "heif", "hif", "avif", "tif", "tiff"];
const VIDEOS: [&str; 12] = [
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "3gp", "3g2", "mts", "m2ts", "mpg", "mpeg",
];

/// What a file called `name` is, if it is a picture or a video.
pub fn media_of(name: &str) -> Option<Media> {
    let (_, ext) = name.rsplit_once('.')?;
    let ext = ext.to_ascii_lowercase();
    let ext = ext.as_str();
    if PICTURES.contains(&ext) {
        Some(Media::Picture)
    } else if CONVERTED.contains(&ext) {
        Some(Media::Converted)
    } else if VIDEOS.contains(&ext) {
        Some(Media::Video)
    } else {
        None
    }
}

/// Is it a file that gets a thumbnail (a picture of any kind, or a video)?
pub fn is_media(name: &str) -> bool {
    media_of(name).is_some()
}

/// What a `Range` header asks of a file of `size` bytes: where to start, how many bytes, and
/// whether it is a partial answer (`false`: the whole file). `None` when nothing of the file is in
/// the range.
pub fn byte_range(header: Option<&str>, size: u64) -> Option<(u64, u64, bool)> {
    let Some(spec) = header.and_then(|r| r.trim().strip_prefix("bytes=")) else {
        return Some((0, size, false));
    };
    let (first, last) = spec.split(',').next().unwrap_or("").split_once('-')?;
    let (start, end) = match (first.trim(), last.trim()) {
        // The last bytes: `-500`.
        ("", n) => (size.saturating_sub(n.parse().ok()?), size),
        (a, "") => (a.parse().ok()?, size),
        (a, b) => {
            let end: u64 = b.parse().ok()?;
            (a.parse().ok()?, end.saturating_add(1).min(size))
        }
    };
    (start < size && end > start).then(|| (start, end - start, true))
}

/// The type a video is served as, from its name.
pub fn video_type(name: &str) -> &'static str {
    match name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("3gp") => "video/3gpp",
        Some("3g2") => "video/3gpp2",
        Some("mpg" | "mpeg") => "video/mpeg",
        Some("mts" | "m2ts") => "video/mp2t",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_comes_from_the_extension_whatever_its_case() {
        assert_eq!(media_of("IMG_1.JPG"), Some(Media::Picture));
        assert_eq!(media_of("a.b.heic"), Some(Media::Converted));
        assert_eq!(media_of("clip.MOV"), Some(Media::Video));
        assert_eq!(media_of("notes.txt"), None);
        assert_eq!(media_of("jpg"), None);
        assert!(is_media("x.webm") && !is_media("x.rs"));
    }

    #[test]
    fn a_range_is_read_in_all_its_forms() {
        assert_eq!(byte_range(None, 1000), Some((0, 1000, false)));
        assert_eq!(byte_range(Some("bytes=0-"), 1000), Some((0, 1000, true)));
        assert_eq!(
            byte_range(Some("bytes=100-199"), 1000),
            Some((100, 100, true))
        );
        assert_eq!(
            byte_range(Some("bytes=900-5000"), 1000),
            Some((900, 100, true))
        );
        assert_eq!(byte_range(Some("bytes=-100"), 1000), Some((900, 100, true)));
        assert_eq!(byte_range(Some("bytes=1000-"), 1000), None);
        assert_eq!(byte_range(Some("bytes=5-2"), 1000), None);
        assert_eq!(byte_range(Some("bytes=a-b"), 1000), None);
    }

    #[test]
    fn a_video_is_served_with_its_type() {
        assert_eq!(video_type("a.MOV"), "video/quicktime");
        assert_eq!(video_type("a.mp4"), "video/mp4");
        assert_eq!(video_type("a.bin"), "application/octet-stream");
    }
}
