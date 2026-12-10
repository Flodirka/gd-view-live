//! Super Sticker images. The API gives a sticker id only; Google publishes
//! the image address of each id in a separate list. A source downloads that
//! list when it starts, if the user allowed it, and holds it in memory until
//! it stops. Without the list a sticker shows its text.

use gdv_core::transport::http::{request, HttpRequest};
use std::collections::HashMap;

/// The setting that allows the download.
pub const SETTING: &str = "youtube_sticker_images";

/// Google's list: one `id,address` line per sticker.
pub const LIST_URL: &str = "https://youtube.googleapis.com/super_stickers/sticker_ids_to_urls.csv";

/// Sticker id to image address.
pub type Stickers = HashMap<String, String>;

/// The lines of the list with an id and an `https` address.
pub fn parse(list: &str) -> Stickers {
    list.lines()
        .filter_map(|line| line.split_once(','))
        .map(|(id, address)| (id.trim(), address.trim()))
        .filter(|(id, address)| !id.is_empty() && address.starts_with("https://"))
        .map(|(id, address)| (id.to_string(), address.to_string()))
        .collect()
}

/// Download and read the list; `None` when that fails.
pub async fn download(url: &str) -> Option<Stickers> {
    match request(HttpRequest::get(url)).await {
        Ok(response) if response.status == 200 => {
            Some(parse(&String::from_utf8_lossy(&response.body)))
        }
        Ok(response) => {
            log::warn!("status={} part=stickers", response.status);
            None
        }
        Err(error) => {
            log::warn!("code={} part=stickers", error.code.as_str());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_keeps_lines_with_an_id_and_an_https_address() {
        let stickers = parse(
            "sticker_one,https://example.invalid/one\r\nsticker_two, https://example.invalid/two\n\
             no_address\nplain,http://example.invalid/plain\n,https://example.invalid/none\n",
        );
        assert_eq!(stickers.len(), 2);
        assert_eq!(stickers["sticker_one"], "https://example.invalid/one");
        assert_eq!(stickers["sticker_two"], "https://example.invalid/two");
    }
}
