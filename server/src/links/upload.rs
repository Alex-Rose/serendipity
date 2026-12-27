//! Previews made elsewhere, such as by a client on the owner's own computer
//! that can open a visible browser to get past a bot check.
//!
//! Unlike the server's own captures, this comes from a client, so everything
//! is checked: the pictures must be the images they claim to be, and the text
//! is cut to the usual lengths. The link keeps its URL: the client's idea of
//! where the page led isn't checked, and a new address would have to be
//! checked for duplicates again.

use std::collections::BTreeMap;

use base64::{Engine, prelude::BASE64_STANDARD};
use bson::{DateTime, oid::ObjectId};
use mongodb::bson;

use super::{DESCRIPTION_MAX, LinkService, TITLE_MAX};
use crate::{
    error::{Error, Result},
    store::{Link, LinkPreview},
    util::{text::clip, web_url},
};

/// A small JPEG, as `data:image/jpeg;base64,...`. The server's are 400 pixels wide.
const THUMBNAIL_MAX: usize = 100 * 1024;
/// The full-size screenshot. The server's are 1280-pixel WebPs of 100–300 kB.
pub const SCREENSHOT_MAX: usize = 4 * 1024 * 1024;
const CATEGORY_MAX: usize = 40;
const DETAILS_MAX: usize = 20;
const DETAIL_NAME_MAX: usize = 40;
const DETAIL_VALUE_MAX: usize = 200;

const THUMBNAIL_PREFIX: &str = "data:image/jpeg;base64,";

/// A preview as a client sends it: a link record's fields, and the screenshot file.
#[derive(Debug, Default)]
pub struct Upload {
    pub title: String,
    pub description: String,
    pub category: String,
    pub metadata: BTreeMap<String, String>,
    /// As in a link record: `data:image/jpeg;base64,...`.
    pub thumbnail: String,
    /// The full-size screenshot (WebP, JPEG or PNG), base64-encoded. Optional.
    pub screenshot: Option<String>,
}

impl LinkService {
    /// Fills in a link's preview from `upload`, replacing any it had. A title
    /// or description the owner typed is kept. A link waiting for the
    /// server's own capture stops waiting: this one wins.
    pub async fn upload_preview(&self, user_id: ObjectId, id: &str, upload: Upload) -> Result<Link> {
        let not_found = || Error::NotFound("That link isn't on your page any more.".into());
        let id = ObjectId::parse_str(id).map_err(|_| not_found())?;
        let link = self.store.link(user_id, id).await?.ok_or_else(not_found)?;
        let checked = check(upload)?;

        let screenshot_name = match &checked.screenshot {
            Some((bytes, kind)) => {
                let url =
                    web_url::parse(&link.url).ok_or_else(|| Error::Invalid("This link has no web address.".into()))?;
                let name =
                    format!("{}-{}.{}", web_url::file_slug(&url), DateTime::now().timestamp_millis(), kind.extension());
                self.store.insert_screenshot_as(user_id, &name, bytes, kind.content_type()).await?;
                name
            }
            None => String::new(),
        };

        let preview = LinkPreview { screenshot_name, ..checked.preview };
        match self.store.set_preview(user_id, id, &preview).await {
            Ok(Some(before)) => {
                // The one it replaces. Read from the update itself, so that
                // two uploads at once can't both remove the same file.
                self.store.delete_screenshot(user_id, &before.screenshot_name).await?;
                self.store.link(user_id, id).await?.ok_or_else(not_found)
            }
            not_saved => {
                self.store.delete_screenshot(user_id, &preview.screenshot_name).await?;
                not_saved?;
                Err(not_found())
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageKind {
    Webp,
    Jpeg,
    Png,
}

impl ImageKind {
    /// What the file says it is, from its first bytes.
    fn of(bytes: &[u8]) -> Option<Self> {
        if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else {
            None
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Webp => "webp",
            Self::Jpeg => "jpg",
            Self::Png => "png",
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Webp => "image/webp",
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
        }
    }
}

struct Checked {
    /// Everything but the screenshot's name, which is given once it's stored.
    preview: LinkPreview,
    screenshot: Option<(Vec<u8>, ImageKind)>,
}

fn invalid(message: &'static str) -> Error {
    Error::Invalid(message.into())
}

fn check(upload: Upload) -> Result<Checked> {
    let thumbnail = upload
        .thumbnail
        .strip_prefix(THUMBNAIL_PREFIX)
        .and_then(|data| BASE64_STANDARD.decode(data).ok())
        .ok_or_else(|| invalid("The thumbnail should be a JPEG, as data:image/jpeg;base64,..."))?;
    if ImageKind::of(&thumbnail) != Some(ImageKind::Jpeg) {
        return Err(invalid("The thumbnail isn't a JPEG."));
    }
    if thumbnail.len() > THUMBNAIL_MAX {
        return Err(invalid("The thumbnail is too big: keep it under 100 kB, about 400 pixels wide."));
    }

    let screenshot = match upload.screenshot.filter(|screenshot| !screenshot.is_empty()) {
        None => None,
        Some(data) => {
            // In base64 it's a third bigger. Checked first, so nothing huge gets decoded.
            if data.len() > SCREENSHOT_MAX / 3 * 4 + 4 {
                return Err(invalid("The screenshot is too big: keep it under 4 MB."));
            }
            let bytes =
                BASE64_STANDARD.decode(data).map_err(|_| invalid("The screenshot should be base64-encoded."))?;
            if bytes.len() > SCREENSHOT_MAX {
                return Err(invalid("The screenshot is too big: keep it under 4 MB."));
            }
            let kind = ImageKind::of(&bytes).ok_or_else(|| invalid("The screenshot should be a WebP, JPEG or PNG."))?;
            Some((bytes, kind))
        }
    };

    let category = upload.category.trim();
    let category = if category.is_empty() { "webpage" } else { category };
    let valid_category = category.len() <= CATEGORY_MAX
        && category.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !valid_category {
        return Err(invalid("The category should be a word like \"article\", in lowercase letters and -."));
    }

    if upload.metadata.len() > DETAILS_MAX {
        return Err(invalid("That's too many details: 20 at most."));
    }
    let mut metadata = BTreeMap::new();
    for (name, value) in upload.metadata {
        let valid_name = (1..=DETAIL_NAME_MAX).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !valid_name {
            return Err(invalid("Details should be named in letters, numbers, - and _."));
        }
        let value = clip(&value, DETAIL_VALUE_MAX);
        if !value.is_empty() {
            metadata.insert(name, value);
        }
    }

    Ok(Checked {
        preview: LinkPreview {
            title: clip(&upload.title, TITLE_MAX),
            description: clip(&upload.description, DESCRIPTION_MAX),
            category: category.to_owned(),
            metadata,
            screenshot_name: String::new(),
            thumbnail: format!("{THUMBNAIL_PREFIX}{}", BASE64_STANDARD.encode(&thumbnail)),
        },
        screenshot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const JPEG: &[u8] = b"\xff\xd8\xff\xe0 a jpeg";
    const WEBP: &[u8] = b"RIFF\0\0\0\0WEBPVP8 ";

    fn thumbnail(bytes: &[u8]) -> String {
        format!("{THUMBNAIL_PREFIX}{}", BASE64_STANDARD.encode(bytes))
    }

    fn upload() -> Upload {
        Upload {
            title: " A title ".into(),
            category: "article".into(),
            metadata: [("author".to_owned(), " Ada ".to_owned()), ("empty".to_owned(), " ".to_owned())].into(),
            thumbnail: thumbnail(JPEG),
            screenshot: Some(BASE64_STANDARD.encode(WEBP)),
            ..Default::default()
        }
    }

    fn error(upload: Upload) -> String {
        check(upload).err().expect("refused").to_string()
    }

    #[test]
    fn accepts_a_link_records_fields() {
        let checked = check(upload()).unwrap();
        assert_eq!(checked.preview.title, "A title");
        assert_eq!(checked.preview.category, "article");
        assert_eq!(checked.preview.metadata, [("author".to_owned(), "Ada".to_owned())].into());
        assert_eq!(checked.preview.thumbnail, thumbnail(JPEG));
        assert_eq!(checked.screenshot, Some((WEBP.to_vec(), ImageKind::Webp)));

        let without = check(Upload { screenshot: None, category: String::new(), ..upload() }).unwrap();
        assert_eq!((without.screenshot, without.preview.category.as_str()), (None, "webpage"));
    }

    #[test]
    fn checks_the_pictures_are_what_they_claim() {
        assert!(error(Upload { thumbnail: "data:image/png;base64,AAAA".into(), ..upload() }).contains("JPEG"));
        assert!(error(Upload { thumbnail: thumbnail(b"<svg onload=alert(1)>"), ..upload() }).contains("isn't a JPEG"));
        let big = [JPEG, &vec![0; THUMBNAIL_MAX]].concat();
        assert!(error(Upload { thumbnail: thumbnail(&big), ..upload() }).contains("too big"));
        let html = Some(BASE64_STANDARD.encode("<html>"));
        assert!(error(Upload { screenshot: html, ..upload() }).contains("WebP, JPEG or PNG"));
        let huge = Some(BASE64_STANDARD.encode(vec![0; SCREENSHOT_MAX + 1]));
        assert!(error(Upload { screenshot: huge, ..upload() }).contains("too big"));
        assert_eq!(ImageKind::of(b"\x89PNG\r\n\x1a\n...."), Some(ImageKind::Png));
    }

    #[test]
    fn keeps_the_text_tidy() {
        assert!(error(Upload { category: "Not<a>category".into(), ..upload() }).contains("category"));
        let odd_name = [("a b".to_owned(), "x".to_owned())].into();
        assert!(error(Upload { metadata: odd_name, ..upload() }).contains("named"));
        let many = (0..=DETAILS_MAX).map(|n| (format!("d{n}"), "x".to_owned())).collect();
        assert!(error(Upload { metadata: many, ..upload() }).contains("too many"));
        let long = check(Upload { title: "x".repeat(500), ..upload() }).unwrap();
        assert_eq!(long.preview.title.chars().count(), TITLE_MAX);
    }
}
