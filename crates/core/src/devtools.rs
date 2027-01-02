//! Pages in headless Chrome, driven through the DevTools protocol.
//!
//! Chrome's command line can print a page but not say how.  The protocol can:
//! <https://chromedevtools.github.io/devtools-protocol/>.
//!
//! Messages go through a pair of pipes and not through a port.  Nobody else can
//! connect to a pipe, and Chrome ends when it closes, so that no browser is left
//! behind if this process is killed.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Value};

use crate::appearance::Appearance;
use crate::file_access::FileGuard;
use crate::load_error::LoadError;
use crate::proxy::{ProxyServer, LOGIN_URL};
use crate::renderer::{AfterLoad, RenderError, PAGE_SIZE_SCRIPT};
use crate::requests::Requests;

/// How long Chrome may take for a step that does not load, print or
/// take a picture.
const STEP_TIMEOUT: Duration = Duration::from_secs(60);
/// The same while it starts for the first time, which takes a second or two.
const START_TIMEOUT: Duration = Duration::from_secs(20);
const LOAD_TIMEOUT: Duration = Duration::from_secs(60);
const PRINT_TIMEOUT: Duration = Duration::from_secs(300);
const PICTURE_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a proxy may take to say that there is no such server.
const PROXY_LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
/// How long Chrome may take to end when asked to.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// How often to look at `window.status`, as in the original.
const STATUS_INTERVAL: Duration = Duration::from_millis(50);

/// Where the script that adds our style sheet runs, so that the page cannot see it.
const STYLE_WORLD: &str = "wkhtmltopdf";

fn failed(message: impl Into<String>) -> RenderError {
    RenderError::RenderFailed(message.into())
}

/// A lock for what is whole whatever happened to another thread.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A running Chrome.  It ends when this is dropped.
struct Chrome {
    process: Child,
    commands: Mutex<Commands>,
    routes: Arc<Mutex<Routes>>,
    /// Whether it knows that the proxy takes the password.
    is_logged_in: Mutex<bool>,
    /// Chrome's profile and its messages.  Removed after Chrome has ended.
    directory: tempfile::TempDir,
}

/// What is sent to Chrome.
struct Commands {
    /// `None` once it is closed.
    pipe: Option<Box<dyn Write + Send>>,
    last_id: u64,
}

/// Which page gets a message from Chrome.  Pages have numbers.
#[derive(Default)]
struct Routes {
    /// What each page reads.  Chrome's pipe is read by a thread of its own.
    pages: HashMap<u64, Sender<Value>>,
    last_page: u64,
    /// Who waits for the answer to a command, by its id.
    commands: HashMap<u64, u64>,
    /// Whose sessions they are, with those of the frames.
    sessions: HashMap<String, u64>,
    /// Who has opened a target.
    targets: HashMap<String, u64>,
    /// Nothing comes any more.
    has_ended: bool,
}

impl Routes {
    /// Hand a message to the page it is for.
    fn pass_on(&mut self, message: Value) {
        let parameters = &message["params"];
        let of_session = |session: &Value| self.sessions.get(session.as_str()?).copied();
        let page = match message["id"].as_u64() {
            Some(id) => self.commands.remove(&id),
            // What is about a session and comes from the browser does not belong to one.
            None => of_session(&message["sessionId"]).or_else(|| {
                let target = parameters["targetInfo"]["targetId"].as_str();
                let of_target = target.and_then(|target| self.targets.get(target).copied());
                of_session(&parameters["sessionId"]).or(of_target)
            }),
        };
        let Some(page) = page else { return };
        if let Some(session) = parameters["sessionId"].as_str() {
            match message["method"].as_str() {
                Some("Target.attachedToTarget") => {
                    self.sessions.insert(session.to_owned(), page);
                }
                Some("Target.detachedFromTarget") => {
                    self.sessions.remove(session);
                }
                _ => {}
            }
        }
        if let Some(sender) = self.pages.get(&page) {
            // It may be closing.
            let _ = sender.send(message);
        }
    }

    fn add_page(&mut self) -> (u64, Receiver<Value>) {
        let (sender, messages) = channel();
        self.last_page += 1;
        if !self.has_ended {
            self.pages.insert(self.last_page, sender);
        }
        (self.last_page, messages)
    }

    fn remove_page(&mut self, page: u64) {
        self.pages.remove(&page);
        self.commands.retain(|_, other| *other != page);
        self.sessions.retain(|_, other| *other != page);
        self.targets.retain(|_, other| *other != page);
    }
}

impl Chrome {
    fn start(
        path: &Path,
        no_sandbox: bool,
        enable_javascript: bool,
        appearance: &Appearance,
        proxy: Option<&ProxyServer>,
    ) -> Result<Self, RenderError> {
        let directory = tempfile::tempdir()?;
        let mut args = vec![
            "--headless=new".to_string(),
            "--disable-gpu".into(),
            "--hide-scrollbars".into(),
            "--no-first-run".into(),
            "--no-default-browser-check".into(),
            // Do not ask for the user's keychain.
            "--password-store=basic".into(),
            "--use-mock-keychain".into(),
            // Pages whose window is behind another one are hidden otherwise, and get
            // neither animations nor timers in time.
            "--disable-backgrounding-occluded-windows".into(),
            // Nobody scrolls to what is further down.
            "--disable-lazy-loading".into(),
            "--remote-debugging-pipe".into(),
            format!("--user-data-dir={}", directory.path().display()),
        ];
        if no_sandbox {
            args.push("--no-sandbox".into());
        }
        if let Some(proxy) = proxy {
            args.extend(proxy_arguments(proxy)?);
        }
        if let Some(settings) = blink_settings(appearance, enable_javascript) {
            write_preferences(&directory.path().join("Default"), appearance)?;
            args.push(settings);
        }
        let stderr = File::create(directory.path().join("stderr"))?;
        let (process, commands, responses) = spawn(path, &args, stderr).map_err(|e| {
            RenderError::BackendUnavailable(format!(
                "failed to run Chrome at '{}': {e}",
                path.display()
            ))
        })?;

        let routes = Arc::new(Mutex::new(Routes::default()));
        let reader = Arc::clone(&routes);
        std::thread::spawn(move || {
            for message in BufReader::new(responses).split(0) {
                let Ok(message) = message else { break };
                let Ok(message) = serde_json::from_slice(&message) else {
                    break;
                };
                lock(&reader).pass_on(message);
            }
            let mut routes = lock(&reader);
            routes.has_ended = true;
            routes.pages.clear();
        });
        Ok(Self {
            process,
            commands: Mutex::new(Commands {
                pipe: Some(commands),
                last_id: 0,
            }),
            routes,
            is_logged_in: Mutex::new(false),
            directory,
        })
    }

    /// Send a command to a session, or to the browser if that is null.  `page` gets the
    /// answer, which has the id that this returns.
    fn send(
        &self,
        page: u64,
        session: Value,
        method: &str,
        parameters: Value,
    ) -> Result<u64, RenderError> {
        let mut commands = lock(&self.commands);
        commands.last_id += 1;
        let id = commands.last_id;
        let mut message = json!({ "id": id, "method": method, "params": parameters });
        if !session.is_null() {
            message["sessionId"] = session;
        }
        let mut message = message.to_string().into_bytes();
        message.push(0);
        lock(&self.routes).commands.insert(id, page);
        let sent = match &mut commands.pipe {
            Some(pipe) => pipe.write_all(&message).and_then(|()| pipe.flush()),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        };
        sent.map(|()| id).map_err(|_| self.has_ended())
    }

    /// The error for a Chrome that is gone, with the last it had to say.
    fn has_ended(&self) -> RenderError {
        let mut stderr = Vec::new();
        if let Ok(mut file) = File::open(self.directory.path().join("stderr")) {
            // What was read counts, even when the rest cannot be.
            let _ = file.read_to_end(&mut stderr);
        }
        let stderr = String::from_utf8_lossy(&stderr);
        let lines: Vec<&str> = stderr.lines().collect();
        let last = lines[lines.len().saturating_sub(10)..].join("\n");
        failed(format!("Chrome ended unexpectedly: {last}"))
    }
}

/// A page in a Chrome, which others can share.  It is closed when this is dropped, and
/// Chrome ends with its last page.
pub(crate) struct ChromePage<'a> {
    chrome: Arc<Chrome>,
    /// Which one this is: see [`Routes`].
    number: u64,
    messages: Receiver<Value>,
    step_timeout: Duration,
    target: Value,
    session: Option<String>,
    /// Those of the frames with a process of their own.
    frame_sessions: Vec<Value>,
    main_frame: Value,
    /// The main frame's document that is not there any more, or not yet.
    blank_document: Value,
    /// What was asked for.
    url: String,
    /// The page has fired its load event.
    is_loaded: bool,
    /// The request that the page came with, its URL and what the server answered: 200
    /// for a file.  Null before that.
    answer: Value,
    /// Why the rest of the page does not come, if it does not.
    interruption: Option<String>,
    has_crashed: bool,
    enable_javascript: bool,
    appearance: &'a Appearance,
    files: FileGuard,
    requests: &'a Requests,
    /// The request for the page itself, the last one if it is redirected, and the
    /// answers to Chrome about it.
    page_request: Value,
    page_answers: Vec<u64>,
    /// The requests that a password was sent with, each with its session and with whether
    /// it was that of the proxy.
    logins: Vec<(Value, Value, bool)>,
    /// What the page and its frames have asked for, by session and request.
    asked: HashMap<(String, String), String>,
    missing_parts: Vec<LoadError>,
    /// The scripts that failed, for the user.
    script_errors: Vec<String>,
}

impl<'a> ChromePage<'a> {
    /// Start Chrome and open an empty page.
    ///
    /// Now and then, on a busy machine, a Chrome ends while it starts or never
    /// answers.  Nobody has seen anything of the page yet, so try another one.
    pub(crate) fn open(
        chrome: &Path,
        no_sandbox: bool,
        enable_javascript: bool,
        appearance: &'a Appearance,
        requests: &'a Requests,
        files: impl Fn() -> FileGuard,
    ) -> Result<Self, RenderError> {
        let start = |timeout| {
            let proxy = requests.proxy.as_ref();
            let chrome = Chrome::start(chrome, no_sandbox, enable_javascript, appearance, proxy)?;
            let chrome = Arc::new(chrome);
            Self::new(
                chrome,
                enable_javascript,
                appearance,
                requests,
                files(),
                timeout,
            )
        };
        let mut page = match start(START_TIMEOUT) {
            Err(RenderError::RenderFailed(_)) => start(STEP_TIMEOUT)?,
            started => started?,
        };
        page.step_timeout = STEP_TIMEOUT;
        Ok(page)
    }

    /// Open another empty page in the same Chrome.  Everything but these two is the same
    /// for both.
    pub(crate) fn opener<'b>(
        &self,
    ) -> impl Fn(&'b Requests, FileGuard) -> Result<ChromePage<'b>, RenderError> + Send + Sync
    where
        'a: 'b,
    {
        let (chrome, appearance) = (Arc::clone(&self.chrome), self.appearance);
        let enable_javascript = self.enable_javascript;
        move |requests, files| {
            ChromePage::new(
                Arc::clone(&chrome),
                enable_javascript,
                appearance,
                requests,
                files,
                STEP_TIMEOUT,
            )
        }
    }

    fn new(
        chrome: Arc<Chrome>,
        enable_javascript: bool,
        appearance: &'a Appearance,
        requests: &'a Requests,
        files: FileGuard,
        step_timeout: Duration,
    ) -> Result<Self, RenderError> {
        let (number, messages) = lock(&chrome.routes).add_page();
        let mut page = Self {
            chrome,
            number,
            messages,
            step_timeout,
            target: Value::Null,
            session: None,
            frame_sessions: Vec::new(),
            main_frame: Value::Null,
            blank_document: Value::Null,
            url: String::new(),
            is_loaded: false,
            answer: Value::Null,
            interruption: None,
            has_crashed: false,
            enable_javascript,
            appearance,
            files,
            requests,
            page_request: Value::Null,
            page_answers: Vec::new(),
            logins: Vec::new(),
            asked: HashMap::new(),
            missing_parts: Vec::new(),
            script_errors: Vec::new(),
        };
        let (target, session) = page.open_target()?;
        page.target = target;
        page.session = session.as_str().map(String::from);
        page.call("Page.enable", json!({}))?;
        page.call("Inspector.enable", json!({}))?;
        let frames = page.call("Page.getFrameTree", json!({}))?;
        let frame = &frames["frameTree"]["frame"];
        page.main_frame = frame["id"].clone();
        page.blank_document = frame["loaderId"].clone();
        page.call("Page.setLifecycleEventsEnabled", json!({ "enabled": true }))?;
        for (method, parameters) in page.preparation() {
            page.call(method, parameters)?;
        }
        Ok(page)
    }

    /// Open an empty page, and give the ids of its target and of a session for it.
    fn open_target(&mut self) -> Result<(Value, Value), RenderError> {
        // In a window of its own.  Otherwise it would be hidden behind the next one, and
        // Chrome slows down what nobody can see.
        let target = json!({ "url": "about:blank", "newWindow": true });
        let target = self.call_browser("Target.createTarget", target)?["targetId"].take();
        if let Some(target) = target.as_str() {
            let mut routes = lock(&self.chrome.routes);
            routes.targets.insert(target.to_owned(), self.number);
        }
        let attach = json!({ "targetId": target, "flatten": true });
        let session = self.call_browser("Target.attachToTarget", attach)?["sessionId"].take();
        Ok((target, session))
    }

    /// What it was not allowed to do, for the user.
    pub(crate) fn warnings(&self) -> Vec<String> {
        let requests = self.requests.warnings(true);
        [requests, self.files.warnings(), self.script_errors.clone()].concat()
    }

    /// The error that the page is there for, if the server sent one.  The page can have
    /// gone elsewhere since it was loaded.
    pub(crate) fn load_error(&self) -> Option<LoadError> {
        let url = self.answer["url"].as_str().unwrap_or(&self.url);
        LoadError::of_answer(url, self.answer["status"].as_i64()?)
    }

    /// The parts of the page that did not load.
    pub(crate) fn missing_parts(&self) -> Vec<LoadError> {
        self.files.missing(self.missing_parts.clone())
    }

    /// Follow what becomes of the parts of the page.
    fn follow_part(&mut self, event: &str, parameters: &Value, session: &Value) {
        // `Other` is the icon of the page, or what it may need later.
        const NOT_SHOWN: [&str; 7] = [
            "CSPViolationReport",
            "Manifest",
            "Media",
            "Other",
            "Ping",
            "Prefetch",
            "Preflight",
        ];
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let id = (text(session), text(&parameters["requestId"]));
        let kind = parameters["type"].as_str().unwrap_or_default();
        let is_page = kind == "Document" && parameters["frameId"] == self.main_frame;
        if event == "Network.requestWillBeSent" {
            // It comes again, with another URL, when the request is redirected.
            let url = parameters["request"]["url"].as_str().unwrap_or_default();
            // A URL with data can be long.
            let is_asked = !url.starts_with("data:") && url != LOGIN_URL;
            if is_asked && !is_page && !NOT_SHOWN.contains(&kind) {
                self.asked.insert(id, url.to_owned());
            }
            return;
        }
        if event == "Network.responseReceived" {
            let response = &parameters["response"];
            let status = response["status"].as_i64().unwrap_or(0);
            let url = response["url"].as_str().unwrap_or_default();
            if let Some(error) = LoadError::of_answer(url, status) {
                if self.asked.remove(&id).is_some() {
                    self.missing_parts.push(error);
                }
            }
            return;
        }
        let Some(url) = self.asked.remove(&id) else {
            return;
        };
        // What Chrome itself does not let the page use, such as a font that is for the
        // pages of another server only, did load.
        let is_refused = parameters.get("blockedReason").is_some()
            || parameters.get("corsErrorStatus").is_some();
        if event == "Network.loadingFailed" && parameters["canceled"] != true && !is_refused {
            self.missing_parts.push(LoadError {
                url,
                message: text(&parameters["errorText"]),
                ..LoadError::default()
            });
        }
    }

    /// The error for a page that is not there.
    fn not_loaded(&self, message: impl Into<String>) -> RenderError {
        let answered = self.load_error();
        RenderError::LoadFailed(LoadError {
            status: answered.and_then(|error| error.status),
            url: self.url.clone(),
            message: message.into(),
            ..LoadError::default()
        })
    }

    /// The same when a server or a proxy wants another password.
    fn no_login(&self, message: String, from_proxy: bool) -> RenderError {
        RenderError::LoadFailed(LoadError {
            status: Some(if from_proxy { 407 } else { 401 }),
            url: self.url.clone(),
            message,
            ..LoadError::default()
        })
    }

    /// Choose whose styles apply, `screen` or `print`, also when it prints.
    pub(crate) fn set_media_type(&mut self, media: &str) -> Result<(), RenderError> {
        self.call("Emulation.setEmulatedMedia", json!({ "media": media }))?;
        Ok(())
    }

    /// Load a page, and do `then` in it.
    pub(crate) fn load(&mut self, url: &str, then: &AfterLoad) -> Result<(), RenderError> {
        self.url = url.into();
        if !self.sends_cookies_itself() {
            self.add_cookies(url)?;
        }
        if self.requests.logs_in_to_proxy_first() {
            self.log_in_to_proxy()?;
        }
        let result =
            self.call_with_timeout("Page.navigate", json!({ "url": url }), LOAD_TIMEOUT)?;
        if let Some(error) = result["errorText"].as_str() {
            if error == "net::ERR_INVALID_AUTH_CREDENTIALS" {
                return Err(self.no_login(Requests::login_failed(url, false), false));
            }
            if error == "net::ERR_HTTP_RESPONSE_CODE_FAILURE" {
                // That is when the server sent nothing to show.
                return Err(self.not_loaded(""));
            }
            return Err(self.not_loaded(error));
        }
        let deadline = Instant::now() + LOAD_TIMEOUT;
        while !self.is_loaded {
            if let Some(error) = self.interruption.take() {
                return Err(self.not_loaded(error));
            }
            if self.next_message(deadline)?.is_none() {
                let seconds = LOAD_TIMEOUT.as_secs();
                return Err(self.not_loaded(format!("it took longer than {seconds} seconds")));
            }
        }
        for script in then.run_scripts {
            let result = self.call("Runtime.evaluate", json!({ "expression": script }))?;
            if let Some(error) = thrown(&result) {
                self.script_errors.push(AfterLoad::warning(&error));
            }
        }
        if let Some(status) = then.window_status {
            // For as long as it takes, as in the original.
            while !self.has_status(status)? {
                self.pause(STATUS_INTERVAL)?;
            }
        }
        self.pause(then.js_delay)?;
        self.add_style_sheet()
    }

    /// Make Chrome know that the proxy takes the password, in a page of its own.
    fn log_in_to_proxy(&mut self) -> Result<(), RenderError> {
        let chrome = Arc::clone(&self.chrome);
        let mut is_logged_in = lock(&chrome.is_logged_in);
        if *is_logged_in {
            return Ok(());
        }
        let (target, session) = self.open_target()?;
        // The event for it has come before the answer, and with it all that
        // `Self::login_to` needs: see `Self::next_message`.
        let id = self.send_to(session, "Page.navigate", json!({ "url": LOGIN_URL }))?;
        // Whatever else the proxy says, it has taken the password.
        let deadline = Instant::now() + PROXY_LOGIN_TIMEOUT;
        while let Some(message) = self.next_message(deadline)? {
            if message["id"] == id {
                break;
            }
        }
        let close = json!({ "targetId": target });
        self.ask_in(Value::Null, "Target.closeTarget", close, STEP_TIMEOUT)?;
        *is_logged_in = true;
        Ok(())
    }

    /// Chrome does not send cookies of a server to it when a local page asks.
    fn sends_cookies_itself(&self) -> bool {
        self.requests.is_local && !self.requests.cookies.is_empty()
    }

    /// Give the page the cookies of the user, which its scripts see too.
    fn add_cookies(&mut self, url: &str) -> Result<(), RenderError> {
        let mut cookies = Vec::new();
        for (name, value) in &self.requests.cookies {
            for host in &self.requests.hosts {
                let mut cookie = json!({ "name": name, "value": value, "path": "/" });
                if host.has_others {
                    cookie["domain"] = format!(".{}", host.name).into();
                } else {
                    cookie["url"] = url.into();
                }
                cookies.push(cookie);
            }
        }
        if !cookies.is_empty() {
            self.call("Network.setCookies", json!({ "cookies": cookies }))?;
        }
        Ok(())
    }

    /// Not a sleep: a page may open a dialog, which stops it until answered.
    fn pause(&mut self, time: Duration) -> Result<(), RenderError> {
        let deadline = Instant::now() + time;
        while self.next_message(deadline)?.is_some() {}
        Ok(())
    }

    fn has_status(&mut self, status: &str) -> Result<bool, RenderError> {
        let script = json!({ "expression": "window.status", "returnByValue": true });
        let answer = self.ask("Runtime.evaluate", script, self.step_timeout)?;
        // Chrome refuses while the page goes elsewhere.
        Ok(answer["result"]["result"]["value"] == status)
    }

    /// Add a style sheet of ours to the page.
    pub(crate) fn add_style(&mut self, css: &str) -> Result<(), RenderError> {
        // Not an element, which a page's content security policy could forbid.
        let script = format!(
            "const sheet = new CSSStyleSheet(); sheet.replaceSync({}); \
             document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet]",
            Value::from(css)
        );
        // In braces, so that the name is not left behind in the page.
        let script = json!({ "expression": format!("{{ {script} }}") });
        let result = self.call("Runtime.evaluate", script)?;
        match thrown(&result) {
            None => Ok(()),
            Some(error) => Err(failed(format!("could not style the page: {error}"))),
        }
    }

    /// Add our style sheet to the page and its frames where it is not: a page can throw
    /// it away, and where no scripts may run ours did not either.
    fn add_style_sheet(&mut self) -> Result<(), RenderError> {
        let Some(css) = self.appearance.style_sheet() else {
            return Ok(());
        };
        let script = Appearance::style_script(&css);
        let result = self.call("Runtime.evaluate", json!({ "expression": script }))?;
        if let Some(error) = thrown(&result) {
            return Err(failed(format!("could not style the page: {error}")));
        }
        let mut sessions = self.frame_sessions.clone();
        sessions.push(self.session.as_deref().into());
        for session in sessions {
            let mut ask = |method, parameters| {
                // A frame can be gone in the meantime, which is an answer too.
                self.ask_in(session.clone(), method, parameters, self.step_timeout)
            };
            let tree = ask("Page.getFrameTree", json!({}))?;
            for frame in frames_in(&tree["result"]["frameTree"]) {
                let world = json!({ "frameId": frame, "worldName": STYLE_WORLD });
                let world = ask("Page.createIsolatedWorld", world)?;
                let world = &world["result"]["executionContextId"];
                if !world.is_null() {
                    let script = json!({ "expression": script, "contextId": world });
                    ask("Runtime.evaluate", script)?;
                }
            }
        }
        Ok(())
    }

    /// Lay the page out for a view of this size in CSS pixels, with as many
    /// pixels in a picture, whatever the screen has.
    pub(crate) fn set_view(&mut self, width: i32, height: i32) -> Result<(), RenderError> {
        self.call(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": width, "height": height, "deviceScaleFactor": 1, "mobile": false }),
        )?;
        Ok(())
    }

    /// Width and height of all of the page, which is at least as large as the
    /// view.
    pub(crate) fn size(&mut self) -> Result<(i32, i32), RenderError> {
        let size = self.evaluate(PAGE_SIZE_SCRIPT)?;
        match (size[0].as_i64(), size[1].as_i64()) {
            (Some(width), Some(height)) => Ok((width as i32, height as i32)),
            _ => Err(failed("Chrome did not say how large the page is")),
        }
    }

    /// Evaluate a script in the page.  What it throws is null.
    pub(crate) fn evaluate(&mut self, script: &str) -> Result<Value, RenderError> {
        let mut result = self.call(
            "Runtime.evaluate",
            json!({ "expression": script, "returnByValue": true }),
        )?;
        Ok(result["result"]["value"].take())
    }

    /// Take a picture of the page from its top left corner on, as PNG.  It may
    /// be larger than the view.
    pub(crate) fn take_picture(&mut self, width: i32, height: i32) -> Result<Vec<u8>, RenderError> {
        let result = self.call_with_timeout(
            "Page.captureScreenshot",
            json!({
                "format": "png",
                "captureBeyondViewport": true,
                "clip": { "x": 0, "y": 0, "width": width, "height": height, "scale": 1 },
            }),
            PICTURE_TIMEOUT,
        )?;
        let data = result["data"].as_str().unwrap_or_default();
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| failed(format!("Chrome sent a broken picture: {e}")))
    }

    /// Print the page, with the parameters of `Page.printToPDF`.
    pub(crate) fn print(&mut self, mut parameters: Value) -> Result<Vec<u8>, RenderError> {
        // In parts, because one message has a limit that a long document exceeds.
        parameters["transferMode"] = "ReturnAsStream".into();
        let result = self.call_with_timeout("Page.printToPDF", parameters, PRINT_TIMEOUT)?;
        let handle = &result["stream"];
        let mut pdf = Vec::new();
        loop {
            let part = self.call("IO.read", json!({ "handle": handle }))?;
            let data = part["data"].as_str().unwrap_or_default();
            if part["base64Encoded"] == true {
                let data = base64::engine::general_purpose::STANDARD.decode(data);
                pdf.extend(data.map_err(|e| failed(format!("Chrome sent a broken PDF: {e}")))?);
            } else {
                pdf.extend(data.as_bytes());
            }
            if part["eof"] != false {
                return Ok(pdf);
            }
        }
    }

    fn call(&mut self, method: &str, parameters: Value) -> Result<Value, RenderError> {
        self.call_with_timeout(method, parameters, self.step_timeout)
    }

    /// The same for the browser and not for the page.
    fn call_browser(&mut self, method: &str, parameters: Value) -> Result<Value, RenderError> {
        let answer = self.ask_in(Value::Null, method, parameters, self.step_timeout)?;
        Self::result_of(method, answer)
    }

    /// Send a command and wait for its result.
    fn call_with_timeout(
        &mut self,
        method: &str,
        parameters: Value,
        timeout: Duration,
    ) -> Result<Value, RenderError> {
        let answer = self.ask(method, parameters, timeout)?;
        Self::result_of(method, answer)
    }

    fn result_of(method: &str, mut answer: Value) -> Result<Value, RenderError> {
        if let Some(error) = answer["error"]["message"].as_str() {
            return Err(failed(format!("Chrome refused {method}: {error}")));
        }
        Ok(answer["result"].take())
    }

    /// Send a command and wait for the answer, which may be that Chrome refuses.
    fn ask(
        &mut self,
        method: &str,
        parameters: Value,
        timeout: Duration,
    ) -> Result<Value, RenderError> {
        let session = Value::from(self.session.as_deref());
        self.ask_in(session, method, parameters, timeout)
    }

    /// The same in a session, or in the browser if that is null.
    fn ask_in(
        &mut self,
        session: Value,
        method: &str,
        parameters: Value,
        timeout: Duration,
    ) -> Result<Value, RenderError> {
        let id = self.send_to(session, method, parameters)?;
        let deadline = Instant::now() + timeout;
        loop {
            let Some(message) = self.next_message(deadline)? else {
                return Err(failed(format!(
                    "Chrome did not answer {method} in {} seconds",
                    timeout.as_secs()
                )));
            };
            if message["id"] == id {
                return Ok(message);
            }
        }
    }

    /// Send a command, and return the id that its result will have.
    fn send(&mut self, method: &str, parameters: Value) -> Result<u64, RenderError> {
        let session = Value::from(self.session.as_deref());
        self.send_to(session, method, parameters)
    }

    /// Send a command to a session, or to the browser if that is null.
    fn send_to(
        &mut self,
        session: Value,
        method: &str,
        parameters: Value,
    ) -> Result<u64, RenderError> {
        self.chrome.send(self.number, session, method, parameters)
    }

    /// The next message, after doing what it asks for; `None` at the deadline.
    fn next_message(&mut self, deadline: Instant) -> Result<Option<Value>, RenderError> {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = match self.messages.recv_timeout(left) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => return Ok(None),
            Err(RecvTimeoutError::Disconnected) => return Err(self.chrome.has_ended()),
        };
        let parameters = &message["params"];
        if let Some(
            event @ ("Network.requestWillBeSent"
            | "Network.responseReceived"
            | "Network.loadingFinished"
            | "Network.loadingFailed"),
        ) = message["method"].as_str()
        {
            self.follow_part(event, parameters, &message["sessionId"]);
        }
        match message["method"].as_str() {
            Some("Page.lifecycleEvent")
                // Those of other frames come earlier: the page waits for them.
                if parameters["name"] == "load"
                    && parameters["frameId"] == self.main_frame
                    && parameters["loaderId"] != self.blank_document =>
            {
                self.is_loaded = true;
            }
            Some("Network.responseReceived")
                if parameters["type"] == "Document"
                    && parameters["frameId"] == self.main_frame =>
            {
                let response = &parameters["response"];
                self.answer = json!({
                    "request": parameters["requestId"],
                    "url": response["url"],
                    "status": response["status"],
                });
            }
            // It is canceled when the page goes elsewhere.
            Some("Network.loadingFailed")
                if parameters["requestId"] == self.answer["request"]
                    && parameters["canceled"] != true =>
            {
                let error = parameters["errorText"].as_str().unwrap_or_default();
                self.interruption = Some(error.into());
            }
            // Nobody is there to answer, so accept what the page suggests.
            Some("Page.javascriptDialogOpening") => {
                let answer = json!({ "accept": true, "promptText": parameters["defaultPrompt"] });
                self.send("Page.handleJavaScriptDialog", answer)?;
            }
            Some("Inspector.targetCrashed") => self.has_crashed = true,
            // It waits for an answer.
            Some("Fetch.requestPaused") => {
                let session = &message["sessionId"];
                // A frame with a process of its own counts its requests anew.
                let is_main = session.as_str() == self.session.as_deref();
                let (method, answer) = self.answer_to(parameters, is_main);
                let id = self.send_to(session.clone(), method, answer)?;
                if is_main && parameters["requestId"] == self.page_request {
                    self.page_answers.push(id);
                }
            }
            Some("Fetch.authRequired") => {
                let session = &message["sessionId"];
                let answer = self.login_to(parameters, session)?;
                let answer = json!({
                    "requestId": parameters["requestId"],
                    "authChallengeResponse": answer,
                });
                self.send_to(session.clone(), "Fetch.continueWithAuth", answer)?;
            }
            // A frame with a process of its own, which waits too.
            Some("Target.attachedToTarget") if self.session.is_some() => {
                let session = &parameters["sessionId"];
                self.frame_sessions.push(session.clone());
                for (method, parameters) in self.preparation() {
                    self.send_to(session.clone(), method, parameters)?;
                }
                self.send_to(
                    session.clone(),
                    "Runtime.runIfWaitingForDebugger",
                    json!({}),
                )?;
            }
            Some("Target.detachedFromTarget") => {
                let session = &parameters["sessionId"];
                self.frame_sessions.retain(|other| other != session);
            }
            // The page would wait forever.
            None if self.page_answers.iter().any(|id| message["id"] == *id) => {
                if let Some(error) = message["error"]["message"].as_str() {
                    return Err(failed(format!("Chrome refused to ask for the page: {error}")));
                }
            }
            _ => {}
        }
        if self.has_crashed {
            return Err(failed("the page crashed in Chrome"));
        }
        Ok(Some(message))
    }

    /// The answer to Chrome when it wants to ask for something.  `is_main` is whether
    /// that is for the process of the page itself.
    fn answer_to(&mut self, paused: &Value, is_main: bool) -> (&'static str, Value) {
        let (id, request) = (&paused["requestId"], &paused["request"]);
        let url = request["url"].as_str().unwrap_or_default();
        let is_document = paused["resourceType"] == "Document";
        if !self.files.allows(url) {
            if is_document {
                // An empty page, as in the original.  An error would show a
                // page of Chrome's or, if aborted, never finish loading.
                let answer = json!({ "requestId": id, "responseCode": 200 });
                return ("Fetch.fulfillRequest", answer);
            }
            let answer = json!({ "requestId": id, "errorReason": "AccessDenied" });
            return ("Fetch.failRequest", answer);
        }

        let requests = self.requests;
        let mut answer = json!({ "requestId": id });
        if url == LOGIN_URL {
            return ("Fetch.continueRequest", answer);
        }
        let mut headers = Vec::new();
        let is_first =
            self.page_request.is_null() && is_document && paused["frameId"] == self.main_frame;
        let is_redirected =
            is_main && paused.get("redirectedRequestId") == Some(&self.page_request);
        let is_page = is_first || is_redirected;
        if is_page {
            self.page_request = id.clone();
        }
        let is_trusted = requests.trusts(url);
        if requests.repeat_headers || (is_page && is_trusted) {
            headers.clone_from(&requests.headers);
        }
        let post = is_first.then(|| requests.post(url)).flatten();
        if let Some((all, body)) = post {
            let body = base64::engine::general_purpose::STANDARD.encode(body);
            answer["method"] = "POST".into();
            answer["postData"] = body.into();
            headers = all;
        }
        if self.sends_cookies_itself() && is_trusted {
            let cookies = requests.cookie_header();
            headers.extend(cookies.map(|cookies| ("Cookie".to_owned(), cookies)));
        }
        if !headers.is_empty() {
            // These take the place of all that Chrome has.
            let chromes = request["headers"].as_object().into_iter().flatten();
            let is_ours = |name: &str| {
                headers
                    .iter()
                    .any(|(own, _)| own.eq_ignore_ascii_case(name))
            };
            let mut all: Vec<Value> = chromes
                .filter(|(name, _)| !is_ours(name))
                .map(|(name, value)| json!({ "name": name, "value": value }))
                .collect();
            let ours = headers.iter();
            all.extend(ours.map(|(name, value)| json!({ "name": name, "value": value })));
            answer["headers"] = all.into();
        }
        ("Fetch.continueRequest", answer)
    }

    /// The answer to a server that wants a password.
    fn login_to(&mut self, parameters: &Value, session: &Value) -> Result<Value, RenderError> {
        let from_proxy = parameters["authChallenge"]["source"] == "Proxy";
        let proxy = self.requests.proxy.as_ref().filter(|_| from_proxy);
        let url = parameters["request"]["url"].as_str().unwrap_or_default();
        let login_failed = |is_refused| match proxy {
            Some(proxy) => proxy.login_failed(is_refused),
            None => Requests::login_failed(url, is_refused),
        };
        let login = match proxy {
            Some(proxy) => proxy.login.as_ref(),
            None => {
                let login = self.requests.login.as_ref();
                login.filter(|_| !from_proxy && self.requests.trusts(url))
            }
        };
        let Some((username, password)) = login else {
            if proxy.is_some() {
                // Nothing would load.
                return Err(self.no_login(login_failed(false), from_proxy));
            }
            return Ok(json!({ "response": "Default" }));
        };
        // A server behind a proxy can want one too.
        let id = (session.clone(), parameters["requestId"].clone(), from_proxy);
        if self.logins.contains(&id) {
            return Err(self.no_login(login_failed(true), from_proxy));
        }
        self.logins.push(id);
        Ok(json!({
            "response": "ProvideCredentials",
            "username": username,
            "password": password,
        }))
    }

    /// The commands that a page needs before it loads, and each frame of it with a
    /// process of its own: to say what servers answer, to ask before it loads something
    /// that [`Self::answer_to`] and [`Self::login_to`] have to do with, not to run
    /// scripts, and to add a style sheet.
    fn preparation(&self) -> Vec<(&'static str, Value)> {
        let requests = self.requests;
        // Nobody asks for what they sent.
        let nothing = json!({ "maxTotalBufferSize": 0, "maxResourceBufferSize": 0 });
        let mut commands = vec![("Network.enable", nothing)];
        let mut patterns = Vec::new();
        if self.files.is_needed() {
            patterns.push(json!({ "urlPattern": "file:*" }));
        }
        // A proxy can want a password too, or refuse it.
        let has_login = requests.login.is_some() || requests.proxy.is_some();
        let has_headers = !requests.headers.is_empty();
        if has_login || (has_headers && requests.repeat_headers) || self.sends_cookies_itself() {
            patterns.push(json!({ "urlPattern": "http*" }));
        } else if has_headers || requests.posts() {
            patterns.push(json!({ "urlPattern": "http*", "resourceType": "Document" }));
        }
        if !patterns.is_empty() {
            let wanted = json!({ "patterns": patterns, "handleAuthRequests": has_login });
            commands.push(("Fetch.enable", wanted));
        }
        if !self.enable_javascript {
            // Those that DevTools evaluates run nevertheless.
            let disabled = json!({ "value": true });
            commands.push(("Emulation.setScriptExecutionDisabled", disabled));
        }
        if let Some(css) = self.appearance.style_sheet() {
            let script = Appearance::style_script(&css);
            let script = json!({ "source": script, "worldName": STYLE_WORLD });
            // Otherwise the frames do not run it.
            commands.push(("Page.enable", json!({})));
            commands.push(("Page.addScriptToEvaluateOnNewDocument", script));
        }
        commands.push((
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true }),
        ));
        commands
    }
}

/// The ids of all frames in an answer of `Page.getFrameTree`.
fn frames_in(tree: &Value) -> Vec<Value> {
    let mut frames = vec![tree["frame"]["id"].clone()];
    let children = tree["childFrames"].as_array();
    frames.extend(children.into_iter().flatten().flat_map(frames_in));
    frames
}

/// Write the settings that DevTools do not know into the profile, which is in `folder`.
fn write_preferences(folder: &Path, appearance: &Appearance) -> std::io::Result<()> {
    let mut preferences = json!({});
    if !appearance.load_images {
        const BLOCK: u8 = 2;
        preferences["profile"]["default_content_setting_values"]["images"] = BLOCK.into();
    }
    if let Some(size) = appearance.minimum_font_size {
        preferences["webkit"]["webprefs"]["minimum_font_size"] = size.into();
    }
    if let Some(encoding) = appearance.default_encoding {
        preferences["intl"]["charset_default"] = encoding.into();
    }
    std::fs::create_dir(folder)?;
    std::fs::write(folder.join("Preferences"), preferences.to_string())
}

/// How to tell Chrome which proxy to use.
fn proxy_arguments(proxy: &ProxyServer) -> Result<[String; 2], RenderError> {
    if proxy.is_socks && proxy.login.is_some() {
        return Err(failed(
            "chrome cannot give a SOCKS proxy a username and a password; webkit can",
        ));
    }
    // Otherwise it asks this machine without the proxy, which the original does not.
    let bypass = ["<-loopback>".to_owned()];
    let bypass = [&bypass[..], &proxy.bypassed_hosts()].concat();
    Ok([
        format!("--proxy-server={}", proxy.url()),
        format!("--proxy-bypass-list={}", bypass.join(";")),
    ])
}

/// The same settings as an argument, if there are any.  The small Chrome that is called
/// `chrome-headless-shell` has no preferences, and the large one forgets these now and
/// then, such as before a picture.
fn blink_settings(appearance: &Appearance, enable_javascript: bool) -> Option<String> {
    let mut settings = Vec::new();
    if !enable_javascript {
        // DevTools tell each frame with a process of its own too, but now and then that
        // comes after its scripts have run.  See `ChromePage::preparation`.
        settings.push("scriptEnabled=false".to_owned());
    }
    if !appearance.load_images {
        // `loadsImagesAutomatically` would still show those of `data:` URLs.
        settings.push("imagesEnabled=false".to_owned());
    }
    if let Some(size) = appearance.minimum_font_size {
        settings.push(format!("minimumFontSize={size}"));
    }
    if let Some(encoding) = appearance.default_encoding {
        settings.push(format!("defaultTextEncodingName={encoding}"));
    }
    (!settings.is_empty()).then(|| format!("--blink-settings={}", settings.join(",")))
}

/// What a script threw, from the result of `Runtime.evaluate`.
fn thrown(result: &Value) -> Option<String> {
    let details = result.get("exceptionDetails")?;
    let exception = &details["exception"];
    // What is thrown can be anything.  An error has its stack in the description.
    let text = match (&exception["description"], &exception["value"]) {
        (Value::String(text), _) => text.lines().next().unwrap_or_default().to_owned(),
        (_, Value::Null) => details["text"].as_str().unwrap_or_default().to_owned(),
        (_, Value::String(text)) => text.clone(),
        (_, value) => value.to_string(),
    };
    Some(text)
}

impl Drop for ChromePage<'_> {
    fn drop(&mut self) {
        // The last one ends with Chrome.
        if lock(&self.chrome.routes).pages.len() > 1 {
            // Errors mean that Chrome is ending already.
            let close = json!({ "targetId": self.target });
            let _ = self.send_to(Value::Null, "Target.closeTarget", close);
        }
        lock(&self.chrome.routes).remove_page(self.number);
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        // Errors mean that it is ending already.
        let _ = self.send(0, Value::Null, "Browser.close", json!({}));
        lock(&self.commands).pipe = None;
        let deadline = Instant::now() + CLOSE_TIMEOUT;
        while matches!(self.process.try_wait(), Ok(None)) {
            if Instant::now() > deadline {
                let _ = self.process.kill();
                let _ = self.process.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

type Pipes = (Child, Box<dyn Write + Send>, Box<dyn Read + Send>);

/// Start Chrome.  It reads commands from file descriptor 3, and writes to 4.
#[cfg(unix)]
fn spawn(chrome: &Path, args: &[String], stderr: File) -> std::io::Result<Pipes> {
    // The shell gives the two pipes their numbers, then becomes Chrome.
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(r#"exec "$0" "$@" 3<&0 4>&1 </dev/null >/dev/null"#)
        .arg(chrome)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .spawn()?;
    let (Some(requests), Some(responses)) = (child.stdin.take(), child.stdout.take()) else {
        unreachable!("both were asked for");
    };
    Ok((child, Box::new(requests), Box::new(responses)))
}

/// Start Chrome.  It is told the handles of its ends of the pipes.
#[cfg(windows)]
fn spawn(chrome: &Path, args: &[String], stderr: File) -> std::io::Result<Pipes> {
    use std::os::windows::io::AsRawHandle;

    let (chrome_reads, requests) = pipe()?;
    let (responses, chrome_writes) = pipe()?;
    for end in [&chrome_reads, &chrome_writes] {
        make_inheritable(end)?;
    }
    let child = Command::new(chrome)
        .args(args)
        .arg(format!(
            "--remote-debugging-io-pipes={},{}",
            chrome_reads.as_raw_handle() as usize,
            chrome_writes.as_raw_handle() as usize,
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()?;
    // This process's copies of Chrome's ends close here.
    Ok((child, Box::new(requests), Box::new(responses)))
}

/// The two ends of a new pipe: one to read from and one to write to.
#[cfg(windows)]
fn pipe() -> std::io::Result<(File, File)> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::System::Pipes::CreatePipe;

    let (mut read, mut write) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: both point to variables that live until the call returns.
    if unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the call succeeded, so both are open handles nobody else owns.
    Ok(unsafe { (File::from_raw_handle(read), File::from_raw_handle(write)) })
}

#[cfg(windows)]
fn make_inheritable(file: &File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};

    // SAFETY: the handle is open, because `file` is.
    let done = unsafe {
        SetHandleInformation(
            file.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    };
    if done == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_page_gets_its_own_messages() {
        let mut routes = Routes::default();
        let (first, first_messages) = routes.add_page();
        let (second, second_messages) = routes.add_page();
        for (page, name) in [(first, "one"), (second, "two")] {
            routes.targets.insert(name.into(), page);
            // The browser says so, and then each page says it of its frames.
            let attached = json!({ "sessionId": name, "targetInfo": { "targetId": name } });
            let attached = json!({ "method": "Target.attachedToTarget", "params": attached });
            routes.pass_on(attached);
            let frame = json!({ "sessionId": format!("{name}/frame") });
            let frame = json!({
                "method": "Target.attachedToTarget",
                "sessionId": name,
                "params": frame,
            });
            routes.pass_on(frame);
        }
        routes.commands.insert(7, first);
        for message in [
            json!({ "id": 7 }),
            // Nobody waits for it any more.
            json!({ "id": 7 }),
            json!({ "method": "A", "sessionId": "two" }),
            json!({ "method": "B", "sessionId": "one/frame" }),
            json!({ "method": "C", "sessionId": "three" }),
            json!({ "method": "D" }),
        ] {
            routes.pass_on(message);
        }
        let got = |messages: &Receiver<Value>| {
            let messages = messages.try_iter().skip(2);
            let name = |message: Value| message["method"].as_str().unwrap_or("answer").to_owned();
            messages.map(name).collect::<Vec<_>>()
        };
        assert_eq!(got(&first_messages), ["answer", "B"]);
        assert_eq!(got(&second_messages), ["A"]);

        routes.remove_page(first);
        routes.pass_on(json!({ "method": "B", "sessionId": "one/frame" }));
        assert!(first_messages.try_recv().is_err());
    }
}
