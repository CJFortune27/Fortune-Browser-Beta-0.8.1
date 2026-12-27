#![windows_subsystem = "windows"]

mod shield;

use std::{cell::RefCell, collections::{HashMap, VecDeque}, fs, path::{Path, PathBuf}, process::Command, rc::Rc, time::{Duration, Instant}};
#[cfg(target_os = "windows")]
use tao::platform::windows::WindowExtWindows;
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event::{Event, StartCause, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Icon, Window, WindowBuilder},
};
use url::{form_urlencoded, Url};
use webview2_com::{BytesReceivedChangedEventHandler, DownloadStartingEventHandler, Microsoft::Web::WebView2::Win32::*};
use windows_core::{Interface, PWSTR};
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder, WebViewExtWindows};

const BAR: f64 = 78.0;
const EXPANDED_BAR: f64 = 300.0;
const NEW_TAB_URL: &str = "fortune://newtab";
const MAX_WALLPAPER_DATA_URL: usize = 6 * 1024 * 1024;

#[derive(Clone)]
struct Preferences {
    search: String,
    theme: String,
    wallpaper_data_url: Option<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            // Google se ofrece como valor inicial, pero el usuario puede elegir
            // libremente entre varios buscadores desde Ajustes.
            search: "google".into(),
            theme: "wine".into(),
            wallpaper_data_url: None,
        }
    }
}

impl Preferences {
    fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("settings.json");
        let mut prefs = Self::default();
        if let Ok(raw) = fs::read_to_string(path) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(search) = value.get("search").and_then(|v| v.as_str()) {
                    if ["google", "bing", "duckduckgo", "startpage", "ecosia", "brave"]
                        .contains(&search)
                    {
                        prefs.search = search.to_string();
                    }
                }
                if let Some(theme) = value.get("theme").and_then(|v| v.as_str()) {
                    if ["wine", "midnight", "ocean", "light"].contains(&theme) {
                        prefs.theme = theme.to_string();
                    }
                }
            }
        }
        let wallpaper_path = data_dir.join("wallpaper.data-url");
        if let Ok(wallpaper) = fs::read_to_string(wallpaper_path) {
            if wallpaper.len() <= MAX_WALLPAPER_DATA_URL && is_allowed_wallpaper(&wallpaper) {
                prefs.wallpaper_data_url = Some(wallpaper);
            }
        }
        prefs
    }

    fn save(&self, data_dir: &Path) {
        let value = serde_json::json!({
            "search": self.search,
            "theme": self.theme,
        });
        if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
            let _ = fs::write(data_dir.join("settings.json"), bytes);
        }
        let wallpaper_path = data_dir.join("wallpaper.data-url");
        if let Some(wallpaper) = &self.wallpaper_data_url {
            let _ = fs::write(wallpaper_path, wallpaper);
        } else {
            let _ = fs::remove_file(wallpaper_path);
        }
    }
}

fn is_allowed_wallpaper(value: &str) -> bool {
    value.starts_with("data:image/png;base64,")
        || value.starts_with("data:image/jpeg;base64,")
        || value.starts_with("data:image/webp;base64,")
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut output = Vec::with_capacity(input.len() * 3 / 4);
    let mut accumulator: u32 = 0;
    let mut bits: u32 = 0;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => (byte - b'A') as u32,
            b'a'..=b'z' => (byte - b'a' + 26) as u32,
            b'0'..=b'9' => (byte - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push(((accumulator >> bits) & 0xff) as u8);
            accumulator &= (1u32 << bits).saturating_sub(1);
        }
    }
    Some(output)
}

fn build_new_tab_html(preferences: &Preferences) -> String {
    let configuration = serde_json::json!({
        "search": preferences.search,
        "wallpaper": preferences.wallpaper_data_url,
    });
    include_str!("newtab.html").replace("__FORTUNE_CONFIG__", &configuration.to_string())
}

fn default_window_icon() -> Option<Icon> {
    Icon::from_rgba(include_bytes!("icon.rgba").to_vec(), 64, 64).ok()
}

fn load_window_icon(data_dir: &Path) -> Option<Icon> {
    let custom_path = data_dir.join("custom-icon.rgba");
    if let Ok(bytes) = fs::read(custom_path) {
        if bytes.len() == 64 * 64 * 4 {
            if let Ok(icon) = Icon::from_rgba(bytes, 64, 64) {
                return Some(icon);
            }
        }
    }
    default_window_icon()
}

struct Tab {
    id: u32,
    url: String,
    title: String,
    view: Option<WebView>,
    used: u64,
}

mod wa;

enum Msg {
    Wa(String),
    Ui(String),
    Url(u32, String),
    Title(u32, String),
    Loaded(u32, String),
    Open(String),
    Count,
    DownloadsChanged,
}


#[derive(Clone)]
struct PageRecord {
    title: String,
    url: String,
}

struct BrowserData {
    bookmarks: VecDeque<PageRecord>,
    history: VecDeque<PageRecord>,
    bookmarks_path: PathBuf,
    history_path: PathBuf,
}

impl BrowserData {
    fn load(data_dir: &Path) -> Self {
        fn read_records(path: &Path, limit: usize) -> VecDeque<PageRecord> {
            let Ok(raw) = fs::read_to_string(path) else { return VecDeque::new(); };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else { return VecDeque::new(); };
            value.as_array().into_iter().flatten().filter_map(|item| {
                Some(PageRecord {
                    title: item.get("title")?.as_str()?.to_string(),
                    url: item.get("url")?.as_str()?.to_string(),
                })
            }).filter(|item| item.url.starts_with("http://") || item.url.starts_with("https://"))
              .take(limit).collect()
        }
        let bookmarks_path = data_dir.join("bookmarks.json");
        let history_path = data_dir.join("history.json");
        Self {
            bookmarks: read_records(&bookmarks_path, 500),
            history: read_records(&history_path, 250),
            bookmarks_path,
            history_path,
        }
    }

    fn save_records(path: &Path, records: &VecDeque<PageRecord>) {
        let value = records.iter().map(|record| serde_json::json!({
            "title": record.title,
            "url": record.url,
        })).collect::<Vec<_>>();
        if let Ok(bytes) = serde_json::to_vec_pretty(&value) { let _ = fs::write(path, bytes); }
    }

    fn visit(&mut self, url: &str, title: &str) {
        if !(url.starts_with("http://") || url.starts_with("https://")) { return; }
        if let Some(index) = self.history.iter().position(|entry| entry.url == url) {
            self.history.remove(index);
        }
        self.history.push_front(PageRecord {
            title: if title.trim().is_empty() { url.to_string() } else { title.to_string() },
            url: url.to_string(),
        });
        self.history.truncate(250);
        Self::save_records(&self.history_path, &self.history);
    }

    fn add_bookmark(&mut self, url: &str, title: &str) {
        if !(url.starts_with("http://") || url.starts_with("https://")) { return; }
        if let Some(index) = self.bookmarks.iter().position(|entry| entry.url == url) {
            self.bookmarks.remove(index);
        }
        self.bookmarks.push_front(PageRecord {
            title: if title.trim().is_empty() { url.to_string() } else { title.to_string() },
            url: url.to_string(),
        });
        self.bookmarks.truncate(500);
        Self::save_records(&self.bookmarks_path, &self.bookmarks);
    }

    fn remove_bookmark(&mut self, index: usize) {
        if index < self.bookmarks.len() {
            self.bookmarks.remove(index);
            Self::save_records(&self.bookmarks_path, &self.bookmarks);
        }
    }

    fn clear_history(&mut self) {
        self.history.clear();
        Self::save_records(&self.history_path, &self.history);
    }

    fn update_history_title(&mut self, url: &str, title: &str) {
        if title.trim().is_empty() { return; }
        if let Some(record) = self.history.iter_mut().find(|record| record.url == url) {
            record.title = title.to_string();
            Self::save_records(&self.history_path, &self.history);
        }
    }

    fn records_json(records: &VecDeque<PageRecord>) -> Vec<serde_json::Value> {
        records.iter().map(|record| serde_json::json!({
            "title": record.title,
            "url": record.url,
        })).collect()
    }
}

#[derive(Clone)]
struct DownloadEntry {
    id: u64,
    url: String,
    path: String,
    status: String,
    received_bytes: u64,
    total_bytes: u64,
}

struct DownloadStore {
    entries: VecDeque<DownloadEntry>,
    next_id: u64,
    history_path: PathBuf,
    downloads_dir: PathBuf,
    operations: HashMap<u64, ICoreWebView2DownloadOperation>,
}

impl DownloadStore {
    fn load(data_dir: &Path) -> Self {
        let history_path = data_dir.join("downloads.json");
        let downloads_dir = std::env::var("USERPROFILE")
            .map(PathBuf::from).unwrap_or_else(|_| data_dir.to_path_buf()).join("Downloads");
        let mut entries = VecDeque::new();
        if let Ok(raw) = fs::read_to_string(&history_path) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(items) = value.as_array() {
                    for item in items.iter().take(50) {
                        if let (Some(id), Some(url), Some(path), Some(status)) = (
                            item.get("id").and_then(|v| v.as_u64()),
                            item.get("url").and_then(|v| v.as_str()),
                            item.get("path").and_then(|v| v.as_str()),
                            item.get("status").and_then(|v| v.as_str()),
                        ) {
                            entries.push_back(DownloadEntry {
                                id, url: url.to_string(), path: path.to_string(),
                                status: if status == "En curso" || status == "Pausada" { "Interrumpida".into() } else { status.to_string() },
                                received_bytes: item.get("received_bytes").and_then(|v| v.as_u64()).unwrap_or(0),
                                total_bytes: item.get("total_bytes").and_then(|v| v.as_u64()).unwrap_or(0),
                            });
                        }
                    }
                }
            }
        }
        let next_id = entries.iter().map(|entry| entry.id).max().unwrap_or(0).saturating_add(1);
        Self { entries, next_id, history_path, downloads_dir, operations: HashMap::new() }
    }

    fn safe_name(name: &str) -> String {
        let cleaned = name.chars().map(|ch| {
            if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') { '_' } else { ch }
        }).collect::<String>();
        let cleaned = cleaned.trim().trim_matches('.').to_string();
        if cleaned.is_empty() || matches!(cleaned.as_str(), "." | "..") { "archivo-descargado".into() } else { cleaned }
    }

    fn destination(&self, url: &str, suggested: &Path) -> PathBuf {
        let _ = fs::create_dir_all(&self.downloads_dir);
        let suggested_name = suggested.file_name().and_then(|v| v.to_str()).filter(|v| !v.trim().is_empty());
        let url_name = Url::parse(url).ok().and_then(|parsed| parsed.path_segments().and_then(|mut segments| segments.next_back().map(str::to_string))).filter(|v| !v.is_empty());
        let name = Self::safe_name(suggested_name.or(url_name.as_deref()).unwrap_or("archivo-descargado"));
        let original = Path::new(&name);
        let stem = original.file_stem().and_then(|v| v.to_str()).unwrap_or("archivo");
        let extension = original.extension().and_then(|v| v.to_str()).map(|v| format!(".{v}")).unwrap_or_default();
        let first = self.downloads_dir.join(&name);
        let is_reserved = |candidate: &PathBuf| self.entries.iter().any(|entry| (entry.status == "En curso" || entry.status == "Pausada") && Path::new(&entry.path) == candidate);
        if !first.exists() && !is_reserved(&first) { return first; }
        for suffix in 1..10_000 {
            let candidate = self.downloads_dir.join(format!("{stem} ({suffix}){extension}"));
            if !candidate.exists() && !is_reserved(&candidate) { return candidate; }
        }
        self.downloads_dir.join(format!("{stem}-{}{}", self.next_id, extension))
    }

    fn start(&mut self, url: String, path: PathBuf) {
        let entry = DownloadEntry { id: self.next_id, url, path: path.to_string_lossy().to_string(), status: "En curso".into(), received_bytes: 0, total_bytes: 0 };
        self.next_id = self.next_id.saturating_add(1);
        self.entries.push_front(entry);
        self.trim_finished();
        self.save();
    }

    fn finish(&mut self, url: &str, path: Option<PathBuf>, success: bool) {
        let path_string = path.map(|value| value.to_string_lossy().to_string());
        // Prioriza la ruta de destino para no confundir dos descargas simultaneas
        // del mismo URL. Si el runtime no devuelve ruta, utiliza la URL como respaldo.
        let matching_index = path_string.as_ref()
            .and_then(|target| self.entries.iter().position(|entry| {
                (entry.status == "En curso" || entry.status == "Pausada")
                    && entry.path.as_str() == target.as_str()
            }))
            .or_else(|| self.entries.iter().position(|entry| {
                (entry.status == "En curso" || entry.status == "Pausada") && entry.url == url
            }));
        if let Some(index) = matching_index {
            let mut finished_id = None;
            if let Some(entry) = self.entries.get_mut(index) {
                if let Some(path) = path_string { entry.path = path; }
                entry.status = if success { "Completada" } else { "Fallida" }.into();
                if success && entry.total_bytes > 0 { entry.received_bytes = entry.total_bytes; }
                finished_id = Some(entry.id);
            }
            if let Some(id) = finished_id { self.operations.remove(&id); }
        }
        self.trim_finished();
        self.save();
    }

    fn trim_finished(&mut self) {
        while self.entries.len() > 50 {
            let oldest_finished = self.entries.iter().rposition(|entry| {
                entry.status != "En curso" && entry.status != "Pausada"
            });
            if let Some(index) = oldest_finished {
                self.entries.remove(index);
            } else {
                // No se descartan descargas activas: es preferible superar el limite
                // temporalmente a perder su seguimiento.
                break;
            }
        }
    }

    fn save(&self) {
        let value = self.entries.iter().map(|entry| serde_json::json!({
            "id": entry.id, "url": entry.url, "path": entry.path, "status": entry.status,
            "received_bytes": entry.received_bytes, "total_bytes": entry.total_bytes,
        })).collect::<Vec<_>>();
        if let Ok(bytes) = serde_json::to_vec_pretty(&value) { let _ = fs::write(&self.history_path, bytes); }
    }

    fn snapshot(&self) -> Vec<serde_json::Value> {
        self.entries.iter().map(|entry| serde_json::json!({
            "id": entry.id, "url": entry.url, "path": entry.path, "name": Path::new(&entry.path).file_name().and_then(|v| v.to_str()).unwrap_or("Descarga"),
            "status": entry.status,
            "received": entry.received_bytes, "total": entry.total_bytes,
            "percent": if entry.total_bytes > 0 { (entry.received_bytes.saturating_mul(100) / entry.total_bytes).min(100) } else { 0 },
        })).collect()
    }

    fn active_id_for_download(&self, url: &str, path: &str) -> Option<u64> {
        self.entries.iter()
            .find(|entry| entry.status == "En curso" && !path.is_empty() && entry.path == path)
            .or_else(|| self.entries.iter().find(|entry| entry.status == "En curso" && entry.url == url))
            .map(|entry| entry.id)
    }

    fn register_operation(&mut self, id: u64, operation: ICoreWebView2DownloadOperation) {
        self.operations.insert(id, operation);
    }

    fn pause(&mut self, id: u64) -> bool {
        let succeeded = self.operations.get(&id)
            .map(|operation| unsafe { operation.Pause().is_ok() })
            .unwrap_or(false);
        if succeeded {
            if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                entry.status = "Pausada".into();
            }
        }
        succeeded
    }

    fn resume(&mut self, id: u64) -> bool {
        let succeeded = self.operations.get(&id)
            .map(|operation| unsafe { operation.Resume().is_ok() })
            .unwrap_or(false);
        if succeeded {
            if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                entry.status = "En curso".into();
            }
        }
        succeeded
    }

    fn cancel(&mut self, id: u64) -> bool {
        let succeeded = self.operations.get(&id)
            .map(|operation| unsafe { operation.Cancel().is_ok() })
            .unwrap_or(false);
        if succeeded {
            self.operations.remove(&id);
            if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                entry.status = "Cancelada".into();
            }
            self.trim_finished();
            self.save();
        }
        succeeded
    }

    fn update_progress(&mut self, id: u64, received: u64, total: u64) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id && entry.status == "En curso") {
            entry.received_bytes = received;
            entry.total_bytes = total;
        }
    }

    fn path_for(&self, id: u64) -> Option<PathBuf> {
        self.entries.iter().find(|entry| entry.id == id).map(|entry| PathBuf::from(&entry.path))
    }

    fn clear_finished(&mut self) {
        self.entries.retain(|entry| entry.status == "En curso" || entry.status == "Pausada");
        self.save();
    }
}

fn attach_download_progress(
    view: &ICoreWebView2,
    store: Rc<RefCell<DownloadStore>>,
    changed: Rc<dyn Fn()>,
) -> windows_core::Result<()> {
    unsafe {
        let view4 = view.cast::<ICoreWebView2_4>()?;
        let progress_store = store.clone();
        let progress_changed = changed.clone();
        let starting = DownloadStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let operation = unsafe { args.DownloadOperation()? };
            let mut uri = PWSTR::null();
            let mut result_path = PWSTR::null();
            unsafe {
                operation.Uri(&mut uri)?;
                operation.ResultFilePath(&mut result_path)?;
            }
            let url = unsafe { webview2_com::take_pwstr(uri) };
            let result_path = unsafe { webview2_com::take_pwstr(result_path) };
            let Some(download_id) = progress_store.try_borrow().ok()
                .and_then(|store| store.active_id_for_download(&url, &result_path)) else {
                return Ok(());
            };
            if let Ok(mut store) = progress_store.try_borrow_mut() {
                store.register_operation(download_id, operation.clone());
            }
            let bytes_store = progress_store.clone();
            let bytes_changed = progress_changed.clone();
            let bytes_handler = BytesReceivedChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(operation) = sender {
                    let mut received = 0i64;
                    let mut total = 0i64;
                    unsafe {
                        operation.BytesReceived(&mut received)?;
                        operation.TotalBytesToReceive(&mut total)?;
                    }
                    if let Ok(mut store) = bytes_store.try_borrow_mut() {
                        store.update_progress(download_id, received.max(0) as u64, total.max(0) as u64);
                    }
                    bytes_changed();
                }
                Ok(())
            }));
            let mut token = 0i64;
            unsafe { operation.add_BytesReceivedChanged(&bytes_handler, &mut token)?; }
            Ok(())
        }));
        let mut token = 0i64;
        view4.add_DownloadStarting(&starting, &mut token)
    }
}

fn open_downloads_folder(downloads_dir: &Path) {
    let _ = fs::create_dir_all(downloads_dir);
    let _ = Command::new("explorer.exe").arg(downloads_dir).spawn();
}

fn reveal_download(path: &Path) {
    if path.exists() {
        let select_arg = format!("/select,{}", path.display());
        let _ = Command::new("explorer.exe").arg(select_arg).spawn();
    } else {
        if let Some(parent) = path.parent() { open_downloads_folder(parent); }
    }
}

fn search_home(_search: &str) -> &'static str {
    NEW_TAB_URL
}

fn search_url(search: &str, query: &str) -> String {
    let encoded = form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
    let template = match search {
        "bing" => "https://www.bing.com/search?q=",
        "duckduckgo" => "https://duckduckgo.com/?q=",
        "startpage" => "https://www.startpage.com/sp/search?query=",
        "ecosia" => "https://www.ecosia.org/search?q=",
        "brave" => "https://search.brave.com/search?q=",
        _ => "https://www.google.com/search?q=",
    };
    format!("{template}{encoded}")
}

fn to_url(input: &str, prefs: &Preferences) -> String {
    let value = input.trim();
    if value.starts_with("http://") || value.starts_with("https://") {
        value.to_string()
    } else if value.starts_with("about:") {
        value.to_string()
    } else if !value.chars().any(char::is_whitespace)
        && (value == "localhost" || value.contains('.') || value.starts_with("127.0.0.1"))
    {
        format!("https://{value}")
    } else {
        search_url(&prefs.search, value)
    }
}

static WA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// Pone la página por encima de la interfaz para que no tape el panel lateral.
fn raise(view: &WebView) {
    #[link(name = "user32")]
    extern "system" { fn SetWindowPos(h: *mut std::ffi::c_void, after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32; }
    let mut h = Default::default();
    unsafe { if view.controller().ParentWindow(&mut h).is_ok() { SetWindowPos(h.0, 0, 0, 0, 0, 0, 0x13); } }
}

fn rects(window: &Window, expanded: bool) -> (Rect, Rect) {
    let size: LogicalSize<f64> = window.inner_size().to_logical(window.scale_factor());
    if WA.load(std::sync::atomic::Ordering::Relaxed) {
        let side = (size.width * 0.55).clamp(360.0, 600.0);
        let rect = |x: f64, y: f64, w: f64, h: f64| Rect { position: LogicalPosition::new(x, y).into(), size: LogicalSize::new(w.max(0.0), h.max(0.0)).into() };
        return (rect(0.0, 0.0, size.width, size.height), rect(side, BAR, size.width - side, size.height - BAR));
    }
    let chrome_height = if expanded { EXPANDED_BAR } else { BAR };
    let make = |y: f64, height: f64| Rect {
        position: LogicalPosition::new(0.0, y).into(),
        size: LogicalSize::new(size.width, height).into(),
    };
    (
        make(0.0, chrome_height.min(size.height)),
        make(chrome_height, (size.height - chrome_height).max(0.0)),
    )
}

fn update_bounds(window: &Window, bar: &WebView, tabs: &[Tab], expanded: bool) {
    let (top, body) = rects(window, expanded);
    let _ = bar.set_bounds(top);
    for view in tabs.iter().filter_map(|tab| tab.view.as_ref()) {
        let _ = view.set_bounds(body);
        if WA.load(std::sync::atomic::Ordering::Relaxed) { raise(view); }
    }
}

// Solo actúa mientras se reproduce un anuncio; sin temporizadores.
const YT_SKIP: &str = r#"if(!window.__fy){window.__fy=1;document.addEventListener('timeupdate',e=>{const v=e.target;if(!v.closest('.ad-showing'))return;document.querySelector('.ytp-skip-ad-button,.ytp-ad-skip-button,.ytp-ad-skip-button-modern')?.click();if(isFinite(v.duration))v.currentTime=v.duration},true)}"#;

fn tab_record(tab: &Tab) -> serde_json::Value {
    serde_json::json!({
        "id": tab.id,
        "title": &tab.title,
        "url": &tab.url,
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = PathBuf::from(std::env::var("LOCALAPPDATA")?).join("Fortune");
    fs::create_dir_all(&data_dir)?;

    let state = Rc::new(RefCell::new(shield::Shield::load(&data_dir)));
    let preferences = Rc::new(RefCell::new(Preferences::load(&data_dir)));
    let downloads = Rc::new(RefCell::new(DownloadStore::load(&data_dir)));
    let browser_data = Rc::new(RefCell::new(BrowserData::load(&data_dir)));
    let events = EventLoopBuilder::<Msg>::with_user_event().build();
    let window_icon = load_window_icon(&data_dir);
    let window = WindowBuilder::new()
        .with_title("Fortune Browser")
        .with_inner_size(LogicalSize::new(1100.0, 720.0))
        .with_window_icon(window_icon)
        .build(&events)?;
    #[cfg(target_os = "windows")]
    window.set_taskbar_icon(load_window_icon(&data_dir));

    let (top, body) = rects(&window, false);
    // Un único WebContext / perfil compartido por la interfaz y todas las pestañas.
    let mut context = WebContext::new(Some(data_dir.join("perfil")));
    let ui_proxy = events.create_proxy();
    let wa_proxy = ui_proxy.clone();
    let wa_cmd = wa::relay(move |js| { let _ = wa_proxy.send_event(Msg::Wa(js)); });
    let bar = WebViewBuilder::new_with_web_context(&mut context)
        .with_bounds(top)
        .with_custom_protocol("fortune".into(), |_, request| {
            let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("wa"))).unwrap_or_default();
            let (kind, body) = match request.uri().path() {
                "/wa.js" => ("text/javascript", std::fs::read(dir.join("wa.js")).unwrap_or_default()),
                "/wa.wasm" => ("application/wasm", std::fs::read(dir.join("wa.wasm")).unwrap_or_default()),
                _ => ("text/html; charset=utf-8", include_bytes!("ui.html").to_vec()),
            };
            wry::http::Response::builder().header("Content-Type", kind)
                .header("Content-Security-Policy", "default-src 'self'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https:; media-src 'self' blob:")
                .body(std::borrow::Cow::from(body)).unwrap()
        })
        .with_url("fortune://localhost/")
        .with_ipc_handler(move |request| {
            let body = request.into_body();
            if let Some(cmd) = body.strip_prefix("wa ") { wa_cmd(cmd); } else { let _ = ui_proxy.send_event(Msg::Ui(body)); }
        })
        .build_as_child(&window)?;

    let proxy = events.create_proxy();
    let shared_state = state.clone();
    let shared_downloads = downloads.clone();
    let shared_preferences = preferences.clone();
    let mut make_tab = move |
        parent: &Window,
        id: u32,
        url: &str,
        area: Rect,
    | -> Result<WebView, Box<dyn std::error::Error>> {
        let (p_nav, p_title, p_open, p_blocked, p_finished, p_download_start, p_download_finish) = (
            proxy.clone(),
            proxy.clone(),
            proxy.clone(),
            proxy.clone(),
            proxy.clone(),
            proxy.clone(),
            proxy.clone(),
        );
        let nav_state = shared_state.clone();
        let download_store_start = shared_downloads.clone();
        let download_store_finish = shared_downloads.clone();
        let is_new_tab = url == NEW_TAB_URL;
        let mut builder = WebViewBuilder::new_with_web_context(&mut context)
            .with_bounds(area)
            .with_hotkeys_zoom(true);
        if is_new_tab {
            let html = build_new_tab_html(&shared_preferences.borrow());
            builder = builder.with_html(html);
        }
        let page = builder
            .with_navigation_handler(move |url| {
                // about:blank es la URL interna del documento de nueva pestaña.
                // No debe reemplazar la URL virtual que se muestra en la barra.
                if url != "about:blank" {
                    if let Ok(mut shield) = nav_state.try_borrow_mut() {
                        shield.reset_page(id, &url);
                    }
                    let _ = p_nav.send_event(Msg::Url(id, url));
                }
                true
            })
            .with_on_page_load_handler(move |event, url| {
                if matches!(event, PageLoadEvent::Finished) {
                    let _ = p_finished.send_event(Msg::Loaded(id, url));
                }
            })
            .with_document_title_changed_handler(move |title| {
                let _ = p_title.send_event(Msg::Title(id, title));
            })
            .with_new_window_req_handler(move |url, _| {
                let _ = p_open.send_event(Msg::Open(url));
                NewWindowResponse::Deny
            })
            .with_download_started_handler(move |url, path| {
                let destination = download_store_start.borrow().destination(&url, path);
                *path = destination.clone();
                download_store_start.borrow_mut().start(url, destination);
                let _ = p_download_start.send_event(Msg::DownloadsChanged);
                true
            })
            .with_download_completed_handler(move |url, path, success| {
                if let Ok(mut store) = download_store_finish.try_borrow_mut() {
                    store.finish(&url, path, success);
                }
                let _ = p_download_finish.send_event(Msg::DownloadsChanged);
            })
            .build_as_child(parent)?;

        shield::attach(
            &page.environment(),
            &page.webview(),
            shared_state.clone(),
            id,
            move || {
                let _ = p_blocked.send_event(Msg::Count);
            },
        )?;
        let progress_proxy = proxy.clone();
        let progress_changed: Rc<dyn Fn()> = Rc::new(move || {
            let _ = progress_proxy.send_event(Msg::DownloadsChanged);
        });
        let _ = attach_download_progress(&page.webview(), shared_downloads.clone(), progress_changed);
        if !is_new_tab {
            page.load_url(url)?;
        }
        Ok(page)
    };

    let home = search_home(&preferences.borrow().search).to_string();
    let mut tabs = vec![Tab {
        id: 0,
        url: home.clone(),
        title: "Nueva pestaña".into(),
        view: None,
        used: 0,
    }];
    tabs[0].view = Some(make_tab(&window, 0, &home, body)?);
    let (mut current, mut next_id, mut clock) = (0usize, 1u32, 0u64);
    let mut panel = String::new();
    let mut find_query = String::new();
    let mut last_shield_refresh = Instant::now();
    let mut count_refresh_pending = false;
    let mut last_download_refresh = Instant::now();
    let mut download_refresh_pending = false;

    let mut loading = std::collections::HashSet::<u32>::new();
    events.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let previous_id = tabs[current].id;

        match event {
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                if count_refresh_pending && panel == "shield" {
                    count_refresh_pending = false;
                    last_shield_refresh = Instant::now();
                } else if download_refresh_pending && panel == "downloads" {
                    download_refresh_pending = false;
                    last_download_refresh = Instant::now();
                } else {
                    return;
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                *control_flow = ControlFlow::Exit;
                return;
            }
            Event::WindowEvent { event: WindowEvent::Resized(_), .. } => {
                update_bounds(&window, &bar, &tabs, !panel.is_empty());
                return;
            }
            Event::UserEvent(message) => match message {
                Msg::Url(id, url) => {
                    loading.insert(id);
                    if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == id) {
                        tab.url = url;
                    }
                }
                Msg::Title(id, title) => {
                    if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == id) {
                        tab.title = if title.trim().is_empty() { "Nueva pestaña".into() } else { title };
                        if let Ok(mut data) = browser_data.try_borrow_mut() { data.update_history_title(&tab.url, &tab.title); }
                    }
                }
                Msg::Loaded(id, url) => {
                    loading.remove(&id);
                    if url != "about:blank" {
                        if let Some(tab) = tabs.iter().find(|tab| tab.id == id) {
                            if let Ok(mut data) = browser_data.try_borrow_mut() { data.visit(&url, &tab.title); }
                            if let Some(view) = &tab.view {
                                if let Ok(shield) = state.try_borrow() {
                                    if let Some(script) = shield.cosmetic_script(&url) {
                                        let _ = view.evaluate_script(&script);
                                        if url.contains("youtube.com/") { let _ = view.evaluate_script(YT_SKIP); }
                                    }
                                }
                            }
                        }
                    }
                }
                Msg::Open(url) => {
                    let id = next_id;
                    next_id = next_id.saturating_add(1);
                    tabs.push(Tab { id, url, title: "Nueva pestaña".into(), view: None, used: 0 });
                    current = tabs.len() - 1;
                    panel.clear();
                    update_bounds(&window, &bar, &tabs, false);
                }
                Msg::DownloadsChanged => {
                    if panel != "downloads" { return; }
                    let next_refresh = last_download_refresh + Duration::from_millis(250);
                    if Instant::now() < next_refresh {
                        download_refresh_pending = true;
                        *control_flow = ControlFlow::WaitUntil(next_refresh);
                        return;
                    }
                    download_refresh_pending = false;
                    last_download_refresh = Instant::now();
                }
                Msg::Count => {
                    // Los contadores se actualizan internamente en cada bloqueo,
                    // pero la interfaz sólo se repinta como máximo cuatro veces
                    // por segundo y únicamente cuando el panel está abierto.
                    if panel != "shield" {
                        return;
                    }
                    let next_refresh = last_shield_refresh + Duration::from_millis(250);
                    if Instant::now() < next_refresh {
                        count_refresh_pending = true;
                        *control_flow = ControlFlow::WaitUntil(next_refresh);
                        return;
                    }
                    count_refresh_pending = false;
                    last_shield_refresh = Instant::now();
                }
                Msg::Wa(js) => { let _ = bar.evaluate_script(&js); return; }
                Msg::Ui(message) => {
                    let (command, argument) = message.split_once(' ').unwrap_or((&message, ""));
                    let mut layout_changed = false;
                    let current_url = tabs[current].url.clone();

                    match command {
                        "go" => {
                            if let Some(view) = tabs[current].view.as_ref() {
                                let target = to_url(argument, &preferences.borrow());
                                let _ = view.load_url(&target);
                            }
                        }
                        "back" => {
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = unsafe { view.webview().GoBack() };
                            }
                        }
                        "fwd" => {
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = unsafe { view.webview().GoForward() };
                            }
                        }
                        "reload" => {
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = view.reload();
                            }
                        }
                        "stop" => {
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = view.evaluate_script("window.stop();");
                            }
                        }
                        "home" => {
                            let html = build_new_tab_html(&preferences.borrow());
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = view.load_html(&html);
                            }
                            tabs[current].url = NEW_TAB_URL.to_string();
                            tabs[current].title = "Nueva pestaña".into();
                            panel.clear();
                            layout_changed = true;
                        }
                        "find" => {
                            find_query = argument.to_string();
                            if !find_query.is_empty() {
                                if let (Some(view), Ok(query)) = (tabs[current].view.as_ref(), serde_json::to_string(&find_query)) {
                                    let script = format!("window.find({query}, false, false, true, false, true, false);");
                                    let _ = view.evaluate_script(&script);
                                }
                            }
                        }
                        "find-next" | "find-prev" => {
                            if !find_query.is_empty() {
                                if let (Some(view), Ok(query)) = (tabs[current].view.as_ref(), serde_json::to_string(&find_query)) {
                                    let backwards = if command == "find-prev" { "true" } else { "false" };
                                    let script = format!("window.find({query}, false, {backwards}, true, false, true, false);");
                                    let _ = view.evaluate_script(&script);
                                }
                            }
                        }
                        "find-clear" => {
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = view.evaluate_script("window.getSelection()?.removeAllRanges();");
                            }
                            find_query.clear();
                        }
                        "panel" => {
                            let requested = argument.trim();
                            panel = if panel == requested || requested.is_empty() { String::new() } else { requested.to_string() };
                            layout_changed = true;
                        }
                        "bookmark-add" => {
                            if let Ok(mut data) = browser_data.try_borrow_mut() {
                                data.add_bookmark(&current_url, &tabs[current].title);
                            }
                            panel = "bookmarks".into();
                            layout_changed = true;
                        }
                        "bookmark-remove" => {
                            if let Ok(index) = argument.parse::<usize>() {
                                if let Ok(mut data) = browser_data.try_borrow_mut() { data.remove_bookmark(index); }
                            }
                        }
                        "bookmark-open" | "history-open" => {
                            if let Ok(index) = argument.parse::<usize>() {
                                let target = if command == "bookmark-open" {
                                    browser_data.borrow().bookmarks.get(index).map(|item| item.url.clone())
                                } else {
                                    browser_data.borrow().history.get(index).map(|item| item.url.clone())
                                };
                                if let (Some(url), Some(view)) = (target, tabs[current].view.as_ref()) { let _ = view.load_url(&url); }
                                panel.clear();
                                layout_changed = true;
                            }
                        }
                        "history-clear" => {
                            if let Ok(mut data) = browser_data.try_borrow_mut() { data.clear_history(); }
                        }
                        "clear-data" => {
                            if let Some(view) = tabs[current].view.as_ref() { let _ = view.clear_all_browsing_data(); }
                            if let Ok(mut data) = browser_data.try_borrow_mut() { data.clear_history(); }
                        }
                        "download-folder" => {
                            let dir = downloads.borrow().downloads_dir.clone();
                            open_downloads_folder(&dir);
                        }
                        "download-reveal" | "download-open" => {
                            if let Ok(id) = argument.parse::<u64>() {
                                if let Some(path) = downloads.borrow().path_for(id) {
                                    if command == "download-reveal" { reveal_download(&path); }
                                    else if path.exists() { let _ = Command::new("explorer.exe").arg(&path).spawn(); }
                                }
                            }
                        }
                        "download-pause" | "download-resume" | "download-cancel" => {
                            if let Ok(id) = argument.parse::<u64>() {
                                if let Ok(mut store) = downloads.try_borrow_mut() {
                                    match command {
                                        "download-pause" => { store.pause(id); }
                                        "download-resume" => { store.resume(id); }
                                        "download-cancel" => { store.cancel(id); }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        "download-clear" => {
                            if let Ok(mut store) = downloads.try_borrow_mut() { store.clear_finished(); }
                        }
                        "print" => {
                            if let Some(view) = tabs[current].view.as_ref() { let _ = view.print(); }
                        }
                        "shield-toggle" => {
                            if let Ok(mut shield) = state.try_borrow_mut() {
                                shield.toggle_enabled();
                            }
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = view.reload();
                            }
                        }
                        "site-toggle" => {
                            if let Ok(mut shield) = state.try_borrow_mut() {
                                shield.toggle_site_exception(&current_url);
                            }
                            if let Some(view) = tabs[current].view.as_ref() {
                                let _ = view.reload();
                            }
                        }
                        "new" => {
                            let id = next_id;
                            next_id = next_id.saturating_add(1);
                            let home = search_home(&preferences.borrow().search).to_string();
                            tabs.push(Tab { id, url: home, title: "Nueva pestaña".into(), view: None, used: 0 });
                            current = tabs.len() - 1;
                            panel.clear();
                            layout_changed = true;
                        }
                        "tab" => {
                            if let Ok(index) = argument.parse::<usize>() {
                                if index < tabs.len() {
                                    current = index;
                                }
                            }
                        }
                        "close" if tabs.len() > 1 => {
                            let id = argument.parse::<u32>().unwrap_or(tabs[current].id);
                            if let Some(index) = tabs.iter().position(|tab| tab.id == id) {
                                if let Ok(mut shield) = state.try_borrow_mut() {
                                    shield.remove_page(id);
                                }
                                tabs.remove(index);
                                if index < current {
                                    current -= 1;
                                } else if index == current {
                                    current = current.min(tabs.len() - 1);
                                }
                            }
                        }
                        "wallpaper-reset" => {
                            let mut prefs = preferences.borrow_mut();
                            prefs.wallpaper_data_url = None;
                            prefs.save(&data_dir);
                            let html = build_new_tab_html(&prefs);
                            for tab in tabs.iter().filter(|tab| tab.url == NEW_TAB_URL) {
                                if let Some(view) = tab.view.as_ref() { let _ = view.load_html(&html); }
                            }
                        }
                        "icon-reset" => {
                            let _ = fs::remove_file(data_dir.join("custom-icon.rgba"));
                            window.set_window_icon(default_window_icon());
                            #[cfg(target_os = "windows")]
                            window.set_taskbar_icon(default_window_icon());
                        }
                        "setting" => {
                            if let Some((key, value)) = argument.split_once(' ') {
                                match key {
                                    "search" if ["google", "bing", "duckduckgo", "startpage", "ecosia", "brave"].contains(&value) => {
                                        let mut prefs = preferences.borrow_mut();
                                        prefs.search = value.to_string();
                                        prefs.save(&data_dir);
                                        let html = build_new_tab_html(&prefs);
                                        for tab in tabs.iter().filter(|tab| tab.url == NEW_TAB_URL) {
                                            if let Some(view) = tab.view.as_ref() { let _ = view.load_html(&html); }
                                        }
                                    }
                                    "theme" if ["wine", "midnight", "ocean", "light"].contains(&value) => {
                                        let mut prefs = preferences.borrow_mut();
                                        prefs.theme = value.to_string();
                                        prefs.save(&data_dir);
                                    }
                                    "wallpaper" if value.len() <= MAX_WALLPAPER_DATA_URL && is_allowed_wallpaper(value) => {
                                        let mut prefs = preferences.borrow_mut();
                                        prefs.wallpaper_data_url = Some(value.to_string());
                                        prefs.save(&data_dir);
                                        let html = build_new_tab_html(&prefs);
                                        for tab in tabs.iter().filter(|tab| tab.url == NEW_TAB_URL) {
                                            if let Some(view) = tab.view.as_ref() { let _ = view.load_html(&html); }
                                        }
                                    }
                                    "icon" => {
                                        if let Some(bytes) = decode_base64(value) {
                                            if bytes.len() == 64 * 64 * 4 {
                                                if let Ok(icon) = Icon::from_rgba(bytes.clone(), 64, 64) {
                                                    if fs::write(data_dir.join("custom-icon.rgba"), &bytes).is_ok() {
                                                        window.set_window_icon(Some(icon));
                                                        #[cfg(target_os = "windows")]
                                                        if let Ok(taskbar_icon) = Icon::from_rgba(bytes, 64, 64) {
                                                            window.set_taskbar_icon(Some(taskbar_icon));
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }

                    if layout_changed {
                        update_bounds(&window, &bar, &tabs, !panel.is_empty());
                    }
                }
            },
            _ => return,
        }

        // Cambio de pestaña: se suspende la anterior y se restaura o crea la nueva.
        if tabs[current].id != previous_id {
            clock = clock.saturating_add(1);
            if let Some(previous) = tabs.iter_mut().find(|tab| tab.id == previous_id) {
                previous.used = clock;
                if let Some(view) = &previous.view {
                    let _ = view.set_visible(false);
                    shield::suspend(&view.webview());
                }
            }
            let (_, body) = rects(&window, !panel.is_empty());
            let tab = &mut tabs[current];
            match &tab.view {
                Some(view) => {
                    let _ = view.set_bounds(body);
                    let _ = view.set_visible(true);
                    shield::resume(&view.webview());
                }
                None => {
                    tab.view = make_tab(&window, tab.id, &tab.url, body).ok();
                }
            }
        }

        let wa_open = panel == "wa";
        if WA.swap(wa_open, std::sync::atomic::Ordering::Relaxed) || wa_open { update_bounds(&window, &bar, &tabs, !panel.is_empty()); }

        let preferences = preferences.borrow();
        let shield = state.borrow();
        let current_tab = &tabs[current];
        let downloads_snapshot = if panel == "downloads" { downloads.borrow().snapshot() } else { Vec::new() };
        let bookmarks_snapshot = if panel == "bookmarks" { BrowserData::records_json(&browser_data.borrow().bookmarks) } else { Vec::new() };
        let history_snapshot = if panel == "history" { BrowserData::records_json(&browser_data.borrow().history) } else { Vec::new() };
        let data = serde_json::json!({
            "tabs": tabs.iter().map(tab_record).collect::<Vec<_>>(),
            "current": current,
            "loading": &loading,
            "url": &current_tab.url,
            "panel": &panel,
            "theme": &preferences.theme,
            "search": &preferences.search,
            "wallpaperSet": preferences.wallpaper_data_url.is_some(),
            "customIcon": data_dir.join("custom-icon.rgba").exists(),
            "shield": shield.snapshot(current_tab.id, &current_tab.url),
            "downloads": downloads_snapshot,
            "bookmarks": bookmarks_snapshot,
            "history": history_snapshot,
        });
        let _ = bar.evaluate_script(&format!("render({data})"));
        count_refresh_pending = false;
        last_shield_refresh = Instant::now();
    });
}
