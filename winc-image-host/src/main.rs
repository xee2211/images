//! Upload a clipboard image to GitHub and insert the remote Markdown link.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

const ACTION: &str = "upload-clipboard";
const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(25);
const EDIT_BUDGET: Duration = Duration::from_secs(28);

const DEFAULT_OWNER: &str = "xee2211";
const DEFAULT_REPO: &str = "images";
const DEFAULT_BRANCH: &str = "Picture";
const DEFAULT_PATH_PREFIX: &str = "img/doc";
const DEFAULT_URL_STYLE: &str = "jsdelivr";

const IMAGE_EXTS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".tif", ".tiff",
];

struct Plugin {
    settings: HashMap<String, String>,
    locale: String,
    busy: bool,
    next_id: u64,
    backlog: VecDeque<Value>,
}

impl Plugin {
    fn new() -> Self {
        Self {
            settings: HashMap::new(),
            locale: "zh-CN".to_string(),
            busy: false,
            next_id: 0,
            backlog: VecDeque::new(),
        }
    }

    fn t(&self, key: &str) -> &'static str {
        let zh = self.locale.starts_with("zh");
        match (zh, key) {
            (true, "busy") => "正在上传上一张图片，请稍后再试。",
            (true, "no_editor") => "请先打开一个 Markdown 文档。",
            (true, "no_file_access") => {
                "插件没有读取当前文档的权限。请在插件设置中允许访问工作区以外的文件。"
            }
            (true, "editor_failed") => "无法读取当前文档：",
            (true, "not_markdown") => "请在 Markdown 文档中上传图片。",
            (true, "readonly") => "当前文档是只读的，无法插入图片链接。",
            (true, "no_image") => "剪贴板里没有图片。请先截图或复制一张图片。",
            (true, "too_large") => "图片超过 20 MiB，未上传。",
            (true, "missing_token") => "请先在插件设置中填写 GitHub Token。",
            (true, "uploading") => "正在上传图片…",
            (true, "uploaded") => "已插入图片链接。",
            (true, "timeout") => "上传超时，文档未修改。请检查网络后重试。",
            (true, "edit_expired") => "图片已上传，但插入链接超时。请把下面的地址贴进文档：",
            (true, "edit_failed") => "图片已上传，但插入链接失败。请把下面的地址贴进文档：",
            (true, "bad_token") => "GitHub Token 无效或没有写入权限。",
            (true, "not_found") => "找不到仓库或分支。请检查用户名、仓库名和分支。",
            (true, "github_error") => "GitHub 上传失败：",
            (true, "clipboard_error") => "无法读取剪贴板图片。",
            (false, "busy") => "Another image is still uploading. Try again in a moment.",
            (false, "no_editor") => "Open a Markdown document first.",
            (false, "no_file_access") => {
                "The plugin cannot read the current document. Allow access to files outside the workspace in the plugin settings."
            }
            (false, "editor_failed") => "Could not read the current document: ",
            (false, "not_markdown") => "Upload images from a Markdown document.",
            (false, "readonly") => {
                "This document is read-only, so the image link was not inserted."
            }
            (false, "no_image") => {
                "The clipboard does not contain an image. Copy a screenshot or image first."
            }
            (false, "too_large") => "The image is larger than 20 MiB and was not uploaded.",
            (false, "missing_token") => "Set the GitHub token in the plugin settings first.",
            (false, "uploading") => "Uploading image…",
            (false, "uploaded") => "Inserted the image link.",
            (false, "timeout") => "The upload timed out and the document was not changed.",
            (false, "edit_expired") => {
                "The image was uploaded, but inserting the link timed out. Paste this URL:"
            }
            (false, "edit_failed") => {
                "The image was uploaded, but the link could not be inserted. Paste this URL:"
            }
            (false, "bad_token") => "The GitHub token is invalid or cannot write to the repository.",
            (false, "not_found") => {
                "The repository or branch was not found. Check the owner, repository and branch."
            }
            (false, "github_error") => "GitHub upload failed: ",
            (false, "clipboard_error") => "Could not read an image from the clipboard.",
            _ => "Unexpected error.",
        }
    }

    fn setting(&self, key: &str) -> String {
        let fallback = match key {
            "owner" => DEFAULT_OWNER,
            "repo" => DEFAULT_REPO,
            "branch" => DEFAULT_BRANCH,
            "pathPrefix" => DEFAULT_PATH_PREFIX,
            "urlStyle" => DEFAULT_URL_STYLE,
            _ => "",
        };
        self.settings
            .get(key)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| fallback.to_string())
    }

    fn notify(&self, message: &str, error: bool) {
        let mut params = json!({ "message": truncate(message, 500) });
        if error {
            params["level"] = json!("error");
        }
        send(&json!({ "method": "winc/notify", "params": params }));
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.next_id += 1;
        let req_id = self.next_id;
        send(&json!({ "id": req_id, "method": method, "params": params }));
        let mut deferred = VecDeque::new();
        let result = loop {
            let Some(message) = read_message() else {
                std::process::exit(0);
            };
            let is_reply = message.get("method").is_none()
                && message.get("id").and_then(Value::as_u64) == Some(req_id);
            if is_reply {
                if let Some(error) = message.get("error") {
                    break Err(error.clone());
                }
                break Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
            deferred.push_back(message);
        };
        self.backlog.extend(deferred);
        result
    }

    fn current_editor(&mut self) -> Result<Value, String> {
        match self.request("winc/getEditor", json!({ "text": false })) {
            Ok(Value::Null) | Ok(Value::Bool(false)) => Err(self.t("no_editor").to_string()),
            Ok(editor) if editor.is_object() => Ok(editor),
            Ok(_) => Err(self.t("no_editor").to_string()),
            Err(error) => {
                log(&format!("getEditor failed: {error}"));
                if error.get("code").and_then(Value::as_i64) == Some(-32010) {
                    Err(self.t("no_file_access").to_string())
                } else {
                    let message = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    Err(format!("{}{message}", self.t("editor_failed")))
                }
            }
        }
    }

    fn secret_token(&mut self) -> Result<String, String> {
        match self.request("winc/getSecret", json!({ "key": "token" })) {
            Ok(result) => {
                let value = result
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if value.is_empty() {
                    Err(self.t("missing_token").to_string())
                } else {
                    Ok(value)
                }
            }
            Err(_) => Err(self.t("missing_token").to_string()),
        }
    }

    fn upload_clipboard(&mut self) {
        if self.busy {
            self.notify(self.t("busy"), true);
            return;
        }
        self.busy = true;
        let started = Instant::now();
        let outcome = self.upload_clipboard_inner(started);
        if let Err(message) = outcome {
            self.notify(&message, true);
        }
        self.busy = false;
    }

    fn upload_clipboard_inner(&mut self, started: Instant) -> Result<(), String> {
        let editor = self.current_editor()?;
        if editor.get("readOnly").and_then(Value::as_bool) == Some(true) {
            return Err(self.t("readonly").to_string());
        }
        if !is_markdown(&editor) {
            return Err(self.t("not_markdown").to_string());
        }

        let owner = self.setting("owner");
        let repo = self.setting("repo");
        let branch = self.setting("branch");
        let prefix = self.setting("pathPrefix");
        let style = self.setting("urlStyle");
        let token = self.secret_token()?;
        let image = read_clipboard_image().map_err(|err| {
            if err == "no_image" {
                self.t("no_image").to_string()
            } else {
                log(&format!("clipboard read failed: {err}"));
                self.t("clipboard_error").to_string()
            }
        })?;
        if image.data.len() > MAX_IMAGE_BYTES {
            return Err(self.t("too_large").to_string());
        }

        self.notify(self.t("uploading"), false);
        let path = github_path(&prefix, &image.ext);
        upload_github(&token, &owner, &repo, &branch, &path, &image.data).map_err(|err| {
            if err == "timeout" {
                self.t("timeout").to_string()
            } else if err == "bad_token" {
                self.t("bad_token").to_string()
            } else if err == "not_found" {
                self.t("not_found").to_string()
            } else {
                format!("{}{err}", self.t("github_error"))
            }
        })?;
        let url = public_url(&style, &owner, &repo, &branch, &path);
        let markdown = format!("![{}]({url})", image.alt);

        if started.elapsed() > EDIT_BUDGET {
            return Err(format!("{} {url}", self.t("edit_expired")));
        }

        let latest = self.current_editor().map_err(|_| {
            format!("{} {url}", self.t("edit_failed"))
        })?;
        match insert_markdown(self, &latest, &markdown) {
            Ok(()) => {
                self.notify(self.t("uploaded"), false);
                Ok(())
            }
            Err(code) => {
                let key = if code == -32004 {
                    "edit_expired"
                } else {
                    "edit_failed"
                };
                Err(format!("{} {url}", self.t(key)))
            }
        }
    }

    fn handle(&mut self, message: Value) {
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let params = message.get("params").cloned().unwrap_or(json!({}));
        match method {
            "winc/initialize" | "winc/settingsChanged" => {
                if method == "winc/initialize" {
                    let locale = params
                        .get("locale")
                        .and_then(Value::as_str)
                        .unwrap_or("zh-CN");
                    self.locale = if locale.starts_with("zh") {
                        "zh-CN".to_string()
                    } else {
                        "en-US".to_string()
                    };
                }
                self.settings = settings_map(params.get("settings"));
            }
            "winc/action" if params.get("action").and_then(Value::as_str) == Some(ACTION) => {
                self.upload_clipboard();
            }
            "winc/exit" => std::process::exit(0),
            _ if message.get("id").is_some() && !method.is_empty() => {
                send(&json!({
                    "id": message.get("id").cloned().unwrap_or(Value::Null),
                    "error": { "code": -32601, "message": "Method not found" }
                }));
            }
            _ => {}
        }
    }
}

struct ClipboardImage {
    data: Vec<u8>,
    ext: String,
    alt: String,
}

fn main() {
    let mut plugin = Plugin::new();
    loop {
        let message = if let Some(queued) = plugin.backlog.pop_front() {
            queued
        } else {
            match read_message() {
                Some(message) => message,
                None => return,
            }
        };
        plugin.handle(message);
    }
}

fn log(message: &str) {
    let _ = writeln!(io::stderr(), "{message}");
}

fn truncate(message: &str, max_chars: usize) -> String {
    message.chars().take(max_chars).collect()
}

fn read_message() -> Option<Value> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut length = None;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(_) => return None,
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let length = length?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn send(payload: &Value) {
    let mut message = payload.clone();
    message["jsonrpc"] = json!("2.0");
    let body = serde_json::to_vec(&message).unwrap_or_else(|_| b"{}".to_vec());
    let mut stdout = io::stdout();
    let _ = write!(stdout, "Content-Length: {}\r\n\r\n", body.len());
    let _ = stdout.write_all(&body);
    let _ = stdout.flush();
}

fn settings_map(value: Option<&Value>) -> HashMap<String, String> {
    let mut settings = HashMap::new();
    let Some(Value::Object(map)) = value else {
        return settings;
    };
    for (key, item) in map {
        if let Some(text) = item.as_str() {
            settings.insert(key.clone(), text.to_string());
        }
    }
    settings
}

fn is_markdown(editor: &Value) -> bool {
    let language = editor
        .get("language")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(language.as_str(), "markdown" | "md" | "mdx") {
        return true;
    }
    let path = editor
        .get("path")
        .and_then(Value::as_str)
        .or_else(|| editor.get("name").and_then(Value::as_str))
        .unwrap_or("")
        .to_ascii_lowercase();
    path.ends_with(".md") || path.ends_with(".markdown")
}

fn detect_image(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if data.starts_with(b"\xff\xd8\xff") {
        Some("jpg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("gif")
    } else if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        Some("webp")
    } else if data.starts_with(b"BM") {
        Some("bmp")
    } else if data.starts_with(b"II*\x00") || data.starts_with(b"MM\x00*") {
        Some("tiff")
    } else {
        None
    }
}

fn read_clipboard_image() -> Result<ClipboardImage, String> {
    let tmp_dir = std::env::temp_dir().join(format!(
        "winc-image-host-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&tmp_dir).map_err(|err| err.to_string())?;
    let raw_path = tmp_dir.join("clipboard.bin");
    let png_path = tmp_dir.join("clipboard.png");
    let output = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", CLIPBOARD_JS, "--"])
        .arg(&raw_path)
        .output()
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let info: Value = serde_json::from_slice(&output.stdout).unwrap_or(json!({}));
    if let Some(file_path) = first_image_file(info.get("files")) {
        let mut data = fs::read(&file_path).map_err(|err| err.to_string())?;
        let mut ext = detect_image(&data).unwrap_or("").to_string();
        if ext == "tiff" || ext == "bmp" || ext.is_empty() {
            convert_to_png(&file_path, &png_path)?;
            data = fs::read(&png_path).map_err(|err| err.to_string())?;
            ext = "png".to_string();
        }
        let alt = file_path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("image")
            .to_string();
        return Ok(ClipboardImage { data, ext, alt });
    }

    let kind = info.get("kind").and_then(Value::as_str).unwrap_or("");
    let clip_path = info.get("path").and_then(Value::as_str).unwrap_or("");
    if matches!(kind, "png" | "tiff") && Path::new(clip_path).is_file() {
        let mut data = fs::read(clip_path).map_err(|err| err.to_string())?;
        let mut ext = detect_image(&data).unwrap_or("").to_string();
        if ext == "tiff" || kind == "tiff" {
            convert_to_png(Path::new(clip_path), &png_path)?;
            data = fs::read(&png_path).map_err(|err| err.to_string())?;
            ext = "png".to_string();
        }
        if ext.is_empty() {
            return Err("no_image".to_string());
        }
        return Ok(ClipboardImage {
            data,
            ext,
            alt: "image".to_string(),
        });
    }
    Err("no_image".to_string())
}

fn first_image_file(files: Option<&Value>) -> Option<PathBuf> {
    let Value::Array(items) = files? else {
        return None;
    };
    for item in items {
        let Some(path) = item.as_str() else {
            continue;
        };
        let path = PathBuf::from(path);
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| format!(".{}", ext.to_ascii_lowercase()))
            .unwrap_or_default();
        if IMAGE_EXTS.contains(&ext.as_str()) {
            return Some(path);
        }
        if let Ok(data) = fs::read(&path) {
            if detect_image(&data[..data.len().min(16)]).is_some() {
                return Some(path);
            }
        }
    }
    None
}

fn convert_to_png(src: &Path, dst: &Path) -> Result<(), String> {
    let output = Command::new("sips")
        .args(["-s", "format", "png"])
        .arg(src)
        .arg("--out")
        .arg(dst)
        .output()
        .map_err(|err| err.to_string())?;
    if !output.status.success() || !dst.is_file() {
        return Err("sips conversion failed".to_string());
    }
    Ok(())
}

fn clean_prefix(prefix: &str) -> String {
    prefix
        .replace('\\', "/")
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
        .collect::<Vec<_>>()
        .join("/")
}

fn github_path(prefix: &str, ext: &str) -> String {
    let now = chrono_utc();
    let stamp = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.0, now.1, now.2, now.3, now.4, now.5
    );
    let unique = format!("{stamp}-{}", random_hex());
    let name = format!("{unique}.{ext}");
    let folder = clean_prefix(prefix);
    let dated = format!("{:04}/{:02}/{name}", now.0, now.1);
    if folder.is_empty() {
        dated
    } else {
        format!("{folder}/{dated}")
    }
}

fn public_url(style: &str, owner: &str, repo: &str, branch: &str, path: &str) -> String {
    let quoted = path
        .split('/')
        .map(percent_encode)
        .collect::<Vec<_>>()
        .join("/");
    let owner_q = percent_encode(owner);
    let repo_q = percent_encode(repo);
    let branch_q = percent_encode(branch);
    if style == "raw" {
        format!("https://raw.githubusercontent.com/{owner_q}/{repo_q}/{branch_q}/{quoted}")
    } else {
        format!("https://cdn.jsdelivr.net/gh/{owner_q}/{repo_q}@{branch_q}/{quoted}")
    }
}

fn upload_github(
    token: &str,
    owner: &str,
    repo: &str,
    branch: &str,
    path: &str,
    data: &[u8],
) -> Result<(), String> {
    upload_github_bytes(token, owner, repo, branch, path, data)
}

fn upload_github_bytes(
    token: &str,
    owner: &str,
    repo: &str,
    branch: &str,
    path: &str,
    data: &[u8],
) -> Result<(), String> {
    let url = format!(
        "https://api.github.com/repos/{}/{}/contents/{}",
        percent_encode(owner),
        percent_encode(repo),
        path.split('/')
            .map(percent_encode)
            .collect::<Vec<_>>()
            .join("/")
    );
    let payload = json!({
        "message": format!("Upload image {}", path.rsplit('/').next().unwrap_or(path)),
        "content": base64_encode(data),
        "branch": branch,
    });
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(UPLOAD_TIMEOUT))
        .http_status_as_error(false)
        .build()
        .into();
    let response = agent
        .put(&url)
        .header("Authorization", &format!("Bearer {token}"))
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header("User-Agent", "winc-local-image-host")
        .header("Content-Type", "application/json")
        .send(payload.to_string())
        .map_err(|err| {
            let text = err.to_string();
            if text.to_ascii_lowercase().contains("timeout") {
                "timeout".to_string()
            } else {
                text
            }
        })?;
    let status = response.status().as_u16();
    let body = response.into_body().read_to_string().unwrap_or_default();
    if (200..300).contains(&status) {
        return Ok(());
    }
    if status == 401 || status == 403 {
        return Err("bad_token".to_string());
    }
    if status == 404 {
        return Err("not_found".to_string());
    }
    let message = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or(body);
    Err(message)
}

fn insert_markdown(plugin: &mut Plugin, editor: &Value, markdown: &str) -> Result<(), i64> {
    let (start, end) = selection_range(editor);
    match plugin.request(
        "winc/applyEdit",
        json!({
            "document": editor.get("document").cloned().unwrap_or(json!(0)),
            "revision": editor.get("revision").cloned().unwrap_or(json!(0)),
            "edits": [{ "start": start, "end": end, "text": markdown }]
        }),
    ) {
        Ok(_) => Ok(()),
        Err(error) => Err(error.get("code").and_then(Value::as_i64).unwrap_or(-32000)),
    }
}

fn selection_range(editor: &Value) -> (Value, Value) {
    if let Some(first) = editor
        .get("selections")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
    {
        let start = first
            .get("start")
            .cloned()
            .unwrap_or(json!({ "line": 1, "column": 1 }));
        let end = first.get("end").cloned().unwrap_or(start.clone());
        (start, end)
    } else {
        let start = json!({ "line": 1, "column": 1 });
        (start.clone(), start)
    }
}

fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut i = 0;
    while i < data.len() {
        let b0 = data[i];
        let b1 = if i + 1 < data.len() { data[i + 1] } else { 0 };
        let b2 = if i + 2 < data.len() { data[i + 2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if i + 1 < data.len() {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < data.len() {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

fn random_hex() -> String {
    let mut bytes = [0u8; 3];
    if let Ok(mut file) = fs::File::open("/dev/urandom") {
        let _ = file.read_exact(&mut bytes);
    } else {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        bytes = nanos.to_le_bytes()[..3].try_into().unwrap_or([1, 2, 3]);
    }
    format!("{:02x}{:02x}{:02x}", bytes[0], bytes[1], bytes[2])
}

fn chrono_utc() -> (i32, u32, u32, u32, u32, u32) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86400) as i64;
    let tod = (secs % 86400) as u32;
    let (year, month, day) = civil_from_days(days);
    (year, month, day, tod / 3600, (tod % 3600) / 60, tod % 60)
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as i32, m as u32, d as u32)
}

const CLIPBOARD_JS: &str = r#"
function run(argv) {
  ObjC.import('AppKit');
  ObjC.import('Foundation');
  const outPath = argv[0];
  const pb = $.NSPasteboard.generalPasteboard;
  const files = [];

  function addPath(value) {
    if (!value) return;
    let text = ObjC.unwrap(value);
    if (!text) return;
    if (text.indexOf('file://') === 0) {
      text = $.NSURL.URLWithString(text).path.js;
    }
    if (text && files.indexOf(text) < 0) files.push(text);
  }

  const fileUrl = pb.stringForType('public.file-url');
  if (fileUrl) addPath(fileUrl);

  const names = pb.propertyListForType('NSFilenamesPboardType');
  if (names) {
    const list = ObjC.deepUnwrap(names);
    if (Array.isArray(list)) {
      for (let i = 0; i < list.length; i++) addPath(list[i]);
    }
  }

  let data = pb.dataForType($.NSPasteboardTypePNG);
  let kind = 'png';
  if (!data || data.length === 0) {
    data = pb.dataForType($.NSPasteboardTypeTIFF);
    kind = 'tiff';
  }
  if (data && data.length > 0) {
    data.writeToFileAtomically($(outPath), true);
    return JSON.stringify({ kind: kind, path: outPath, files: files });
  }
  return JSON.stringify({ kind: 'none', path: '', files: files });
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_settings_use_defaults() {
        let plugin = Plugin::new();
        assert_eq!(plugin.setting("owner"), "xee2211");
        assert_eq!(plugin.setting("repo"), "images");
        assert_eq!(plugin.setting("branch"), "Picture");
        assert_eq!(plugin.setting("pathPrefix"), "img/doc");
        assert_eq!(plugin.setting("urlStyle"), "jsdelivr");
    }

    #[test]
    fn public_urls_match_existing_notes() {
        let url = public_url(
            "jsdelivr",
            "xee2211",
            "images",
            "Picture",
            "img/doc/a.png",
        );
        assert_eq!(
            url,
            "https://cdn.jsdelivr.net/gh/xee2211/images@Picture/img/doc/a.png"
        );
    }

    #[test]
    fn detects_png() {
        assert_eq!(detect_image(b"\x89PNG\r\n\x1a\nxxxx"), Some("png"));
    }
}
