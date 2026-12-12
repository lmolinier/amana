//! Motion photos: a JPEG with a short MP4 video stuck on its end (Pixel phones, and the ones that
//! follow Google's format). The backup keeps the file whole; this finds the video in it.
//!
//! The XMP at the start of the file says where: the item `video/mp4` of its container has a
//! `Length` (the older form says `MicroVideoOffset`), counted from the end of the file.

/// How much of the start of the file holds the XMP.
pub const HEAD: usize = 256 * 1024;

/// The attribute `name="N"` in `tag`, as a number.
fn number(tag: &str, name: &str) -> Option<u64> {
    let key = format!("{name}=\"");
    let at = tag.find(&key)? + key.len();
    let digits: String = tag[at..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Where the video would start in a file of `size` bytes that begins with `head`: `None` if it is
/// not a motion photo. The caller checks that an MP4 is there ([`is_mp4`]).
pub fn video_start(head: &[u8], size: u64) -> Option<u64> {
    if head.len() < 4 || head[0] != 0xFF || head[1] != 0xD8 {
        return None;
    }
    // Bytes as characters: the XMP is text, the rest of the head is not and never matches.
    let text: String = head.iter().map(|&b| b as char).collect();
    if !text.contains("MotionPhoto") && !text.contains("MicroVideo") {
        return None;
    }
    let mut length = None;
    let mut rest = text.as_str();
    while let Some(at) = rest.find("<Container:Item") {
        let tag = &rest[at..];
        let end = tag.find('>')?;
        let tag = &tag[..end];
        if tag.contains("video/mp4") {
            length = number(tag, "Item:Length");
            if length.is_some() {
                break;
            }
        }
        rest = &rest[at + end..];
    }
    let length = length
        .filter(|&l| l > 0)
        .or_else(|| number(&text, "MicroVideoOffset"))?;
    (length > 16 && length < size).then(|| size - length)
}

/// Whether `first8` (the first bytes found at the start of the video) are an MP4 box: `ftyp`.
pub fn is_mp4(first8: &[u8]) -> bool {
    first8.len() >= 8 && &first8[4..8] == b"ftyp"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(xmp: &str) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8];
        v.extend_from_slice(xmp.as_bytes());
        v
    }

    #[test]
    fn the_container_says_where_the_video_starts() {
        let head = photo(
            r#"<x:xmpmeta GCamera:MotionPhoto="1"><Container:Item Item:Mime="image/jpeg" Item:Length="0"/><Container:Item Item:Mime="video/mp4" Item:Semantic="MotionPhoto" Item:Length="5000"/></x:xmpmeta>"#,
        );
        assert_eq!(video_start(&head, 20_000), Some(15_000));
    }

    #[test]
    fn the_older_form_is_understood() {
        let head = photo(r#"<rdf GCamera:MicroVideo="1" GCamera:MicroVideoOffset="777"/>"#);
        assert_eq!(video_start(&head, 10_000), Some(9_223));
    }

    #[test]
    fn a_plain_picture_or_a_silly_length_is_not_a_motion_photo() {
        assert_eq!(video_start(&photo("<x:xmpmeta/>"), 10_000), None);
        assert_eq!(video_start(b"GIF89a MotionPhoto", 10_000), None);
        let head =
            photo(r#"MotionPhoto <Container:Item Item:Mime="video/mp4" Item:Length="99999"/>"#);
        assert_eq!(video_start(&head, 10_000), None);
        assert!(is_mp4(b"\0\0\0\x18ftypmp42"));
        assert!(!is_mp4(b"\0\0\0\x18moovmp42"));
    }
}
