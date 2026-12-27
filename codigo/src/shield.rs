use adblock::{lists::{FilterSet, ParseOptions, RuleTypes}, request::Request, Engine};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    time::UNIX_EPOCH,
};
use url::Url;
use webview2_com::{
    Microsoft::Web::WebView2::Win32::*,
    WebResourceRequestedEventHandler,
};
use windows_core::{w, Interface, PWSTR};

const MAX_RECENT_BLOCKS: usize = 24;

#[derive(Default)]
struct PageStats {
    host: String,
    url: String,
    evaluated: u64,
    blocked: u64,
    recent: VecDeque<BlockedEntry>,
}

struct BlockedEntry {
    url: String,
    kind: String,
}

pub struct Shield {
    engine: Engine,
    pub on: bool,
    pages: HashMap<u32, PageStats>,
    total_evaluated: u64,
    total_blocked: u64,
    exceptions: HashSet<String>,
    exceptions_path: PathBuf,
    enabled_path: PathBuf,
    loaded_lists: Vec<String>,
}

impl Shield {
    pub fn load(data: &Path) -> Self {
        let lists_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("lists")))
            .unwrap_or_default();
        let files = [
            ("EasyList", lists_dir.join("easylist.txt")),
            ("EasyPrivacy", lists_dir.join("easyprivacy.txt")),
        ];
        let loaded_lists = files
            .iter()
            .filter(|(_, path)| path.is_file())
            .map(|(name, _)| (*name).to_string())
            .collect::<Vec<_>>();

        // El nombre v2 invalida la caché antigua, que sólo contenía reglas de red.
        let dat = data.join("engine-v2.dat");
        let signature_path = data.join("engine-v2.signature");
        // La firma registra también las listas ausentes, para no restaurar reglas
        // antiguas si el usuario elimina EasyList o EasyPrivacy.
        let signature = files
            .iter()
            .map(|(name, path)| match fs::metadata(path) {
                Ok(metadata) => {
                    let modified = metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                        .map(|duration| duration.as_nanos())
                        .unwrap_or_default();
                    format!("{name}:{}:{modified}", metadata.len())
                }
                Err(_) => format!("{name}:missing"),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut engine = Engine::default();
        let fresh = dat.is_file()
            && fs::read_to_string(&signature_path).is_ok_and(|saved| saved == signature);
        let restored = fresh
            && fs::read(&dat).is_ok_and(|bytes| engine.deserialize(&bytes).is_ok());

        if !restored {
            let mut set = FilterSet::new(false);
            let opts = ParseOptions {
                // Cargamos reglas de red y cosméticas para que el navegador pueda
                // bloquear solicitudes y ocultar elementos publicitarios.
                rule_types: RuleTypes::All,
                ..Default::default()
            };
            let mut any = false;
            for (_, file) in &files {
                if let Ok(contents) = fs::read_to_string(file) {
                    if !contents.trim().is_empty() {
                        set.add_filter_list(contents, opts);
                        any = true;
                    }
                }
            }
            engine = Engine::new_with_filter_set(set);
            if any {
                let _ = fs::write(&dat, engine.serialize());
                let _ = fs::write(&signature_path, &signature);
            } else {
                let _ = fs::remove_file(&dat);
                let _ = fs::remove_file(&signature_path);
            }
        }

        let exceptions_path = data.join("site-exceptions.json");
        let enabled_path = data.join("adblock-enabled.json");
        let enabled = fs::read_to_string(&enabled_path)
            .ok()
            .and_then(|s| serde_json::from_str::<bool>(&s).ok())
            .unwrap_or(true);
        let exceptions = fs::read_to_string(&exceptions_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|host| host.to_ascii_lowercase())
            .collect();

        Self {
            engine,
            on: enabled,
            pages: HashMap::new(),
            total_evaluated: 0,
            total_blocked: 0,
            exceptions,
            exceptions_path,
            enabled_path,
            loaded_lists,
        }
    }

    pub fn reset_page(&mut self, tab_id: u32, page_url: &str) {
        self.pages.insert(
            tab_id,
            PageStats {
                host: Self::host_for(page_url).unwrap_or_default(),
                url: page_url.to_string(),
                ..PageStats::default()
            },
        );
    }

    pub fn remove_page(&mut self, tab_id: u32) {
        self.pages.remove(&tab_id);
    }

    /// Diferencia el documento principal pendiente de una navegación de un
    /// documento solicitado por un iframe. Si no hay URL de navegación conocida,
    /// se falla de forma abierta para no bloquear accidentalmente la página.
    pub fn is_top_level_document(&self, tab_id: u32, request_url: &str) -> bool {
        let Some(page) = self.pages.get(&tab_id) else {
            return true;
        };
        let normalize = |value: &str| {
            Url::parse(value).ok().map(|mut url| {
                url.set_fragment(None);
                url.to_string()
            })
        };
        match (normalize(&page.url), normalize(request_url)) {
            (Some(expected), Some(actual)) => expected == actual,
            _ => page.url == request_url,
        }
    }

    pub fn toggle_enabled(&mut self) {
        self.on = !self.on;
        if let Ok(value) = serde_json::to_vec(&self.on) {
            let _ = fs::write(&self.enabled_path, value);
        }
    }

    fn host_for(value: &str) -> Option<String> {
        let host = Url::parse(value)
            .ok()?
            .host_str()?
            .to_ascii_lowercase();
        Some(host.strip_prefix("www.").unwrap_or(&host).to_string())
    }

    fn is_excepted_host(&self, host: &str) -> bool {
        if host.is_empty() || self.exceptions.is_empty() {
            return false;
        }
        self.exceptions.iter().any(|excepted| {
            host == excepted.as_str()
                || host
                    .strip_suffix(excepted.as_str())
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
    }

    fn is_excepted(&self, page_url: &str) -> bool {
        Self::host_for(page_url)
            .is_some_and(|host| self.is_excepted_host(&host))
    }

    /// Evalúa una solicitud ya interceptada por WebView2. El motor y las listas
    /// viven durante toda la sesión; no se recompilan ni se copian por petición.
    pub fn should_block(
        &mut self,
        tab_id: u32,
        target_url: &str,
        page_url: &str,
        resource_type: &str,
        method: &str,
    ) -> bool {
        if !self.on {
            return false;
        }
        // WebView2 puede entregar Source vacío durante los primeros recursos de
        // una navegación. Usamos la URL capturada en NavigationStarting como respaldo.
        let resolved_page_url = if page_url.is_empty() {
            self.pages.get(&tab_id).map(|stats| stats.url.clone()).unwrap_or_default()
        } else {
            page_url.to_string()
        };
        let page_host = self
            .pages
            .get(&tab_id)
            .map(|stats| stats.host.as_str())
            .unwrap_or_default();
        if self.is_excepted_host(page_host) {
            return false;
        }

        let stats = self.pages.entry(tab_id).or_default();
        stats.evaluated = stats.evaluated.saturating_add(1);
        self.total_evaluated = self.total_evaluated.saturating_add(1);

        let method = if method.trim().is_empty() { "get" } else { method };
        let blocked = Request::new(target_url, &resolved_page_url, resource_type, &method.to_ascii_lowercase())
            .is_ok_and(|request| self.engine.check_network_request(&request).should_block());

        if blocked {
            self.total_blocked = self.total_blocked.saturating_add(1);
            let stats = self.pages.entry(tab_id).or_default();
            stats.blocked = stats.blocked.saturating_add(1);
            let logged_url = target_url.chars().take(260).collect::<String>();
            stats.recent.push_front(BlockedEntry {
                url: logged_url,
                kind: resource_type.to_string(),
            });
            stats.recent.truncate(MAX_RECENT_BLOCKS);
        }
        blocked
    }

    pub fn toggle_site_exception(&mut self, page_url: &str) -> bool {
        let Some(host) = Self::host_for(page_url) else {
            return false;
        };
        if !self.exceptions.remove(&host) {
            self.exceptions.insert(host);
        }
        self.save_exceptions();
        self.is_excepted(page_url)
    }

    fn save_exceptions(&self) {
        let mut hosts = self.exceptions.iter().cloned().collect::<Vec<_>>();
        hosts.sort_unstable();
        if let Ok(json) = serde_json::to_vec_pretty(&hosts) {
            let _ = fs::write(&self.exceptions_path, json);
        }
    }

    pub fn snapshot(&self, tab_id: u32, page_url: &str) -> serde_json::Value {
        let empty = PageStats::default();
        let stats = self.pages.get(&tab_id).unwrap_or(&empty);
        let host = Self::host_for(page_url).unwrap_or_default();
        let recent = stats
            .recent
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "url": &entry.url,
                    "kind": &entry.kind,
                })
            })
            .collect::<Vec<_>>();

        serde_json::json!({
            "on": self.on,
            "evaluated": stats.evaluated,
            "blocked": stats.blocked,
            "totalEvaluated": self.total_evaluated,
            "totalBlocked": self.total_blocked,
            "host": host,
            "exception": self.is_excepted(page_url),
            "recent": recent,
            "lists": &self.loaded_lists,
        })
    }

    /// Genera una inyección CSS cosmética para la página actual. Se aplica al
    /// terminar la carga, sin crear un WebView o un proceso adicional.
    pub fn cosmetic_script(&self, page_url: &str) -> Option<String> {
        if !self.on || self.is_excepted(page_url) {
            return None;
        }
        let resources = self.engine.url_cosmetic_resources(page_url);
        let mut selectors = resources.hide_selectors.into_iter().collect::<Vec<_>>();
        selectors.sort_unstable();
        let injected_script = resources.injected_script;
        if selectors.is_empty() && injected_script.trim().is_empty() {
            return None;
        }
        let selectors_json = serde_json::to_string(&selectors).ok()?;
        Some(format!(
            "(()=>{{const selectors={selectors_json};if(selectors.length){{const style=document.createElement('style');style.setAttribute('data-fortune-cosmetic','1');style.textContent=selectors.map(s=>s+'{{display:none!important}}').join('\\n');(document.head||document.documentElement).appendChild(style);}}}})();\n{injected_script}"
        ))
    }
}

unsafe fn take(p: PWSTR) -> String {
    webview2_com::take_pwstr(p)
}

pub fn attach(
    env: &ICoreWebView2Environment,
    view: &ICoreWebView2,
    state: Rc<RefCell<Shield>>,
    tab_id: u32,
    changed: impl Fn() + 'static,
) -> windows_core::Result<()> {
    let env = env.clone();
    unsafe {
        view.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |sender, args| {
            let Some(args) = args else { return Ok(()) };
            let request = args.Request()?;
            let mut uri = PWSTR::null();
            request.Uri(&mut uri)?;
            let url = take(uri);
            let mut method_ptr = PWSTR::null();
            request.Method(&mut method_ptr)?;
            let method = take(method_ptr);

            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
            args.ResourceContext(&mut context)?;
            let kind = match context {
                // Se omite el documento principal, pero se evalúan los documentos
                // de iframes como sub_frame.
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => {
                    let is_top_level = state
                        .try_borrow()
                        .map(|shield| shield.is_top_level_document(tab_id, &url))
                        .unwrap_or(true);
                    if is_top_level {
                        return Ok(());
                    }
                    "sub_frame"
                },
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
                | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "xmlhttprequest",
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
                _ => "other",
            };

            let mut source = PWSTR::null();
            if let Some(webview) = sender {
                webview.Source(&mut source)?;
            }
            let source_url = if source.is_null() {
                String::new()
            } else {
                take(source)
            };

            let blocked = state
                .try_borrow_mut()
                .is_ok_and(|mut shield| shield.should_block(tab_id, &url, &source_url, kind, &method));
            if blocked {
                args.SetResponse(&env.CreateWebResourceResponse(None, 403, w!("Blocked by Fortune"), w!(""))?)?;
                changed();
            }
            Ok(())
        }));
        let mut token = 0;
        view.add_WebResourceRequested(&handler, &mut token)
    }
}

/// Suspende una vista inactiva. No se mezcla TrySuspend/Resume con
/// MemoryUsageTargetLevel para evitar dos políticas de memoria incompatibles.
pub fn suspend(view: &ICoreWebView2) {
    // Una pestaña que está sonando no se suspende.
    if let Ok(v) = view.cast::<ICoreWebView2_8>() {
        let mut audio = windows_core::BOOL::default();
        if unsafe { v.IsDocumentPlayingAudio(&mut audio) }.is_ok() && audio.as_bool() { return; }
    }
    if let Ok(v) = view.cast::<ICoreWebView2_3>() {
        let done = webview2_com::TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
        let _ = unsafe { v.TrySuspend(&done) };
    }
}

pub fn resume(view: &ICoreWebView2) {
    if let Ok(v) = view.cast::<ICoreWebView2_3>() {
        let _ = unsafe { v.Resume() };
    }
}
