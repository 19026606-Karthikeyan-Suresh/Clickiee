//! Single-request Chrome/Edge native messaging host. The browser owns these
//! pipes and starts a fresh host for each explicitly requested rewrite.
use crate::{
    analysis::actions::rewrite,
    platform::{Source, win::window::describe},
    services::{privacy, settings},
};
use serde::Deserialize;
use serde_json::json;
use std::io::{Read, Write};

pub const EXTENSION_ORIGIN: &str = "chrome-extension://bjhjmhjionflgnadpfpkbpbiagiekcif/";

#[derive(Deserialize)]
struct Selection {
    page: String,
    url: String,
    text: String,
}

fn read_request(mut input: impl Read) -> Result<Selection, String> {
    let mut header = [0; 4];
    input
        .read_exact(&mut header)
        .map_err(|_| "Missing request.")?;
    let size = u32::from_le_bytes(header) as usize;
    if size > 128 * 1024 {
        return Err("Selection request is too large.".into());
    }
    let mut body = vec![0; size];
    input
        .read_exact(&mut body)
        .map_err(|_| "Incomplete request.")?;
    let selection: Selection =
        serde_json::from_slice(&body).map_err(|_| "Invalid selection request.")?;
    for raw in [&selection.page, &selection.url] {
        let url = reqwest::Url::parse(raw).map_err(|_| "Invalid page URL.")?;
        if !matches!(url.scheme(), "https" | "http") || !url.has_host() {
            return Err("Select text on a web page.".into());
        }
    }
    if selection.text.len() > 16000 || !selection.text.chars().any(char::is_alphanumeric) {
        return Err("Select readable text up to 16 KB.".into());
    }
    Ok(selection)
}

fn run() -> Result<String, String> {
    let source = Source::foreground();
    let request = read_request(std::io::stdin().lock())?;
    let source = source?;
    let directory = dirs::config_dir().ok_or("Clickiee settings are unavailable.")?;
    let config = settings::read_file(directory.join("com.clickiee.desktop").join("settings.json"))?;
    if !config.highlight_peek {
        return Err("Enable highlight suggestions in Clickiee Settings.".into());
    }
    source.guard_browser_tab(&request.page, &config.blocklist)?;
    if privacy::blocked(&source.exe, "", &request.url, &config.blocklist) {
        return Err(crate::platform::BLOCKED.into());
    }
    let mut context = describe(&source);
    let (text, count) = privacy::scrub(&request.text);
    context.text = text;
    context.redactions += count;
    context.site = privacy::site(&request.url);
    tauri::async_runtime::block_on(rewrite::browser_paraphrase(&config, &context))
}

pub fn serve() {
    let response = match run() {
        Ok(text) => json!({ "text": text }),
        Err(error) => json!({ "error": error }),
    };
    let bytes = response.to_string().into_bytes();
    let mut out = std::io::stdout().lock();
    let _ = out
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .and_then(|_| out.write_all(&bytes))
        .and_then(|_| out.flush());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(text: &str, url: &str) -> Vec<u8> {
        let body = json!({ "page": "https://example.test", "url": url, "text": text }).to_string();
        let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
        bytes.extend(body.bytes());
        bytes
    }

    #[test]
    fn reads_one_bounded_utf8_selection() {
        let valid = frame("你好 👋", "https://example.test/frame");
        assert_eq!(read_request(valid.as_slice()).unwrap().text, "你好 👋");
        assert!(read_request(&valid[..valid.len() - 1]).is_err());
        assert!(read_request(&u32::MAX.to_le_bytes()[..]).is_err());
        assert!(read_request(frame("private", "file:///private").as_slice()).is_err());
        assert!(
            read_request(frame(&"你".repeat(6000), "https://example.test").as_slice()).is_err()
        );
    }
}
