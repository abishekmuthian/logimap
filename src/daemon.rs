use crate::{
    config::Config,
    icons,
    inject::{self, STOP},
    paint, render,
};
use anyhow::{Context, Result, ensure};
use logilinux::{Button, Event, Keypad};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use zbus::blocking::{Connection, Proxy};
const KWIN: &str = "org.kde.KWin";
const SCRIPT: &str = "logimap-focus";
const BUS: &str = "org.logimap.Focus1";
const RETRY: Duration = Duration::from_secs(2);
const RESUME_SETTLE: Duration = Duration::from_secs(2);
pub fn install(bus: &Connection) -> Result<()> {
    let scripting = Proxy::new(bus, KWIN, "/Scripting", "org.kde.kwin.Scripting")?;
    if scripting.call::<_, _, bool>("isScriptLoaded", &(SCRIPT,))? {
        return Ok(());
    }
    let folder = crate::config::path()?
        .parent()
        .ok_or_else(|| anyhow::anyhow!("config directory"))?
        .to_owned();
    fs::create_dir_all(&folder)?;
    let path = folder.join("logimap-focus.js");
    let tmp = tempfile::NamedTempFile::new_in(folder)?;
    fs::write(tmp.path(), include_str!("../kwin_script/logimap-focus.js"))?;
    tmp.persist(&path)?;
    let id: i32 = scripting.call("loadScript", &(path.to_string_lossy().as_ref(), SCRIPT))?;
    ensure!(id >= 0, "KWin refused script");
    Proxy::new(
        bus,
        KWIN,
        format!("/Scripting/Script{id}"),
        "org.kde.kwin.Script",
    )?
    .call::<_, _, ()>("run", &())?;
    Ok(())
}
enum Message {
    Focus(String, String),
    Press(Button),
    Resumed(Instant),
}

fn watch_resume(bus: &Connection, tx: SyncSender<Message>) -> Result<thread::JoinHandle<()>> {
    let logind = Proxy::new(
        bus,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )?;
    let signals = logind.receive_signal("PrepareForSleep")?;
    Ok(thread::spawn(move || {
        for signal in signals {
            if matches!(signal.body().deserialize::<bool>(), Ok(false))
                && tx.send(Message::Resumed(Instant::now())).is_err()
            {
                break;
            }
        }
    }))
}
struct Focus(SyncSender<Message>);
// Handle activations in arrival order, including the bus daemon's sender check.
#[zbus::interface(name = "org.logimap.Focus1", spawn = false)]
impl Focus {
    async fn notify(
        &self,
        class: &str,
        _resource: &str,
        title: &str,
        _pid: i32,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] bus: &zbus::Connection,
    ) -> zbus::fdo::Result<()> {
        let owner = zbus::fdo::DBusProxy::new(bus)
            .await?
            .get_name_owner(
                zbus::names::BusName::try_from(KWIN)
                    .map_err(|_| zbus::fdo::Error::Failed("invalid bus name".into()))?,
            )
            .await?;
        if header.sender() != Some(&*owner) || class.len() > 4096 || title.len() > 65536 {
            return Err(zbus::fdo::Error::AccessDenied(
                "invalid focus notification".into(),
            ));
        }
        self.0
            .try_send(Message::Focus(class.into(), title.into()))
            .map_err(|_| zbus::fdo::Error::Failed("busy".into()))
    }
}
type Job = (Arc<Config>, String, usize);
type Pending = Arc<Mutex<Option<Job>>>;
#[derive(Default)]
struct Screen {
    current: Option<Job>,
    cache: HashMap<(String, usize), Vec<u8>>,
}

impl Screen {
    fn update(
        &mut self,
        job: Option<Job>,
        reopened: bool,
        write: impl FnOnce(&[u8]) -> Result<()>,
    ) -> Result<()> {
        if let Some(job) = job {
            if self
                .current
                .as_ref()
                .is_none_or(|old| !Arc::ptr_eq(&old.0, &job.0))
            {
                self.cache.clear();
                icons::clear_caches();
            }
            self.current = Some(job);
        } else if !reopened {
            return Ok(());
        }
        let Some((cfg, name, page)) = &self.current else {
            return Ok(());
        };
        if self.cache.len() >= 32 {
            self.cache.clear();
        }
        let key = (name.clone(), *page);
        if !self.cache.contains_key(&key) {
            self.cache.insert(
                key.clone(),
                render::screen_frame(&cfg.profiles[name], *page)?,
            );
        }
        write(&self.cache[&key])
            .with_context(|| format!("writing profile {name:?} page {}", page + 1))
    }
}

fn display(tx: SyncSender<Message>, next: Pending, wake: mpsc::Receiver<()>) {
    let mut screen = Screen::default();
    while !STOP.load(Ordering::Relaxed) {
        let result = (|| -> Result<()> {
            let mut device = Keypad::open()?;
            let mut reader = device.reader()?;
            diagnostic!("Keypad opened");
            let disconnected = AtomicBool::new(false);
            thread::scope(|scope| {
                scope.spawn(|| {
                    while !STOP.load(Ordering::Relaxed) && !disconnected.load(Ordering::Relaxed) {
                        match reader.ready(Duration::from_millis(200)) {
                            Ok(false) => continue,
                            Err(_) => break,
                            Ok(true) => {}
                        }
                        let Ok(events) = reader.read() else { break };
                        for event in events {
                            if let Event::Button(button, true) = event {
                                let _ = tx.try_send(Message::Press(button));
                            }
                        }
                    }
                    disconnected.store(true, Ordering::Relaxed);
                });
                let mut reopened = true;
                while !STOP.load(Ordering::Relaxed) && !disconnected.load(Ordering::Relaxed) {
                    let job = next.lock().ok().and_then(|mut slot| slot.take());
                    if let Err(e) = screen.update(job, reopened, |frame| {
                        paint(&mut device, frame)?;
                        // Let the LCD process this JPEG. Focus and input handling continue
                        // while the pending slot coalesces intervening page changes.
                        thread::sleep(Duration::from_millis(80));
                        Ok(())
                    }) {
                        disconnected.store(true, Ordering::Relaxed);
                        return Err(e);
                    }
                    reopened = false;
                    let _ = wake.recv_timeout(Duration::from_millis(200));
                }
                Ok(())
            })
        })();
        if let Err(e) = result {
            diagnostic!("Keypad unavailable: {e:#}");
        }
        if !STOP.load(Ordering::Relaxed) {
            let _ = wake.recv_timeout(RETRY);
        }
    }
}
struct State {
    cfg: Arc<Config>,
    name: String,
    pages: HashMap<String, usize>,
    focus: Option<(String, String)>,
    dirty: bool,
    resume_repaint: Option<Instant>,
}
impl State {
    fn new(cfg: Config) -> Self {
        Self {
            name: cfg.default_profile.clone(),
            cfg: Arc::new(cfg),
            pages: HashMap::new(),
            focus: None,
            dirty: true,
            resume_repaint: None,
        }
    }
    fn reload(&mut self, new: Config) {
        self.pages.retain(|key, i| {
            if let Some(p) = new.profiles.get(key) {
                *i = (*i).min(p.count() - 1);
                true
            } else {
                false
            }
        });
        self.name = self
            .focus
            .as_ref()
            .map_or(&*new.default_profile, |(c, t)| new.resolve(c, t))
            .to_owned();
        self.cfg = Arc::new(new);
        self.dirty = true;
    }
    fn page(&self) -> usize {
        self.pages.get(&self.name).copied().unwrap_or(0)
    }
    fn paint_job(&mut self, now: Instant) -> Option<Job> {
        if self.resume_repaint.is_some_and(|due| now >= due) {
            self.resume_repaint = None;
            self.dirty = true;
            diagnostic!(
                "Requesting repaint after resume: profile {:?}, page {}",
                self.name,
                self.page() + 1
            );
        }
        std::mem::take(&mut self.dirty).then(|| (self.cfg.clone(), self.name.clone(), self.page()))
    }
    fn handle(&mut self, msg: Message) -> Option<Vec<inject::Step>> {
        let profile = &self.cfg.profiles[&self.name];
        match msg {
            Message::Resumed(at) => self.resume_repaint = Some(at + RESUME_SETTLE),
            Message::Focus(c, t) => {
                let name = self.cfg.resolve(&c, &t);
                if self.name != name {
                    self.name = name.to_owned();
                    self.dirty = true;
                }
                self.focus = Some((c, t));
            }
            Message::Press(Button::Grid(i)) => {
                let b = profile.page(self.page()).get(&format!("GRID_{i}"))?;
                return inject::parse(&b.shortcut).ok();
            }
            Message::Press(key @ (Button::Previous | Button::Next)) => {
                let n = profile.count();
                if n > 1 {
                    let next = (self.page() + if key == Button::Next { 1 } else { n - 1 }) % n;
                    self.pages.insert(self.name.clone(), next);
                    self.dirty = true;
                }
            }
            _ => {}
        }
        None
    }
}
pub fn run(config: Config, path: PathBuf) -> Result<()> {
    let bus = Connection::session()?;
    let (tx, rx) = mpsc::sync_channel(128);
    bus.object_server()
        .at("/org/logimap/Focus1", Focus(tx.clone()))?;
    bus.request_name_with_flags(BUS, zbus::fdo::RequestNameFlags::DoNotQueue.into())?;
    diagnostic!("Acquired org.logimap.Focus1");
    if let Err(e) = install(&bus) {
        diagnostic!("KWin integration: {e}");
    }
    use signal_hook::{
        consts::{SIGHUP, SIGINT, SIGTERM},
        iterator::Signals,
    };
    static RELOAD: AtomicBool = AtomicBool::new(false);
    let mut signals = Signals::new([SIGTERM, SIGINT, SIGHUP])?;
    let signal_thread = thread::spawn(move || {
        for signal in signals.forever() {
            if signal == SIGHUP {
                RELOAD.store(true, Ordering::Relaxed);
            } else {
                STOP.store(true, Ordering::Relaxed);
                break;
            }
        }
    });
    let (send, receive) = mpsc::sync_channel::<Vec<inject::Step>>(16);
    let worker = thread::spawn(move || {
        let mut backend = inject::Injector::open().ok();
        if backend.is_some() {
            diagnostic!("Using built-in uinput");
        } else {
            diagnostic!("uinput unavailable, keyboard fallback only");
        }
        while let Ok(steps) = receive.recv() {
            if STOP.load(Ordering::Relaxed) {
                break;
            }
            let result = match &mut backend {
                Some(i) => i.run(&steps),
                None => inject::fallback(&steps),
            };
            if let Err(e) = result {
                diagnostic!("Input failed: {e}");
                backend = inject::Injector::open().ok();
            }
        }
    });
    let next = Arc::new(Mutex::new(None));
    let pending = next.clone();
    let (wake, events) = mpsc::sync_channel(1);
    let resume = Connection::system()
        .map_err(anyhow::Error::from)
        .and_then(|bus| Ok((watch_resume(&bus, tx.clone())?, bus)))
        .map_err(|e| diagnostic!("Resume notifications unavailable: {e:#}"))
        .ok();
    let hardware = thread::spawn(move || display(tx, pending, events));
    let mut state = State::new(config);
    let stamp = || fs::metadata(&path).and_then(|m| m.modified()).ok();
    let mut last = stamp();
    let mut check = Instant::now();
    while !STOP.load(Ordering::Relaxed) {
        if check.elapsed() >= Duration::from_millis(400) {
            check = Instant::now();
            let updated = stamp();
            if RELOAD.swap(false, Ordering::Relaxed) || last != updated {
                last = updated;
                match Config::load(&path) {
                    Ok(new) => state.reload(new),
                    Err(e) => diagnostic!("Keeping previous configuration: {e:#}"),
                }
            }
        }
        if let Some(job) = state.paint_job(Instant::now()) {
            if let Ok(mut slot) = next.lock() {
                *slot = Some(job);
            }
            let _ = wake.try_send(());
        }
        if let Ok(msg) = rx.recv_timeout(Duration::from_millis(200))
            && let Some(steps) = state.handle(msg)
            && send.try_send(steps).is_err()
        {
            diagnostic!("Macro queue full");
        }
    }
    drop(send);
    drop(rx);
    if let Some((listener, bus)) = resume {
        let _ = bus.close();
        let _ = listener.join();
    }
    let _ = wake.try_send(());
    let _ = worker.join();
    let _ = hardware.join();
    let _ = signal_thread.join();
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_state() -> Result<()> {
        let mut cfg: Config = serde_json::from_str(
            r#"{"profiles":{"default":{"keys":{"GRID_0":{"shortcut":"a"}},"extra_pages":[{},{"GRID_0":{"shortcut":"b"}}]},"zed":{"match":{"wm_class":"zed"}}}}"#,
        )?;
        cfg.validate()?;
        let mut state = State::new(cfg.clone());
        assert_eq!(state.paint_job(Instant::now()).map(|j| j.2), Some(0));
        assert_eq!(
            state.handle(Message::Press(Button::Grid(0))),
            Some(inject::parse("a")?)
        );
        assert_eq!(state.handle(Message::Press(Button::Previous)), None);
        assert_eq!(
            state.handle(Message::Press(Button::Grid(0))),
            Some(inject::parse("b")?)
        );
        assert_eq!(state.page(), 2);
        state.handle(Message::Focus("ZED".into(), String::new()));
        assert_eq!(
            state.paint_job(Instant::now()).map(|(_, n, i)| (n, i)),
            Some(("zed".into(), 0))
        );
        state.handle(Message::Press(Button::Next));
        assert!(state.paint_job(Instant::now()).is_none());
        state.handle(Message::Focus("other".into(), String::new()));
        assert_eq!(state.page(), 2);
        state.handle(Message::Press(Button::Next));
        assert_eq!(state.page(), 0);
        state.handle(Message::Press(Button::Previous));
        cfg.profiles["default"].extra_pages.pop();
        state.reload(cfg.clone());
        assert_eq!(state.page(), 1);
        assert!(state.paint_job(Instant::now()).is_some());
        state.reload(cfg);
        assert!(state.paint_job(Instant::now()).is_some());
        Ok(())
    }
    struct TestBus {
        process: std::process::Child,
        _runtime: tempfile::TempDir,
        address: String,
    }
    impl Drop for TestBus {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
    impl TestBus {
        fn start() -> Result<Self> {
            use std::io::{BufRead, BufReader};
            use std::process::{Command, Stdio};

            let runtime = tempfile::tempdir()?;
            let process = Command::new("dbus-daemon")
                .env("XDG_RUNTIME_DIR", runtime.path())
                .args(["--session", "--nofork", "--print-address"])
                .stdout(Stdio::piped())
                .spawn()?;
            let mut bus = Self {
                process,
                _runtime: runtime,
                address: String::new(),
            };
            let stdout = bus.process.stdout.take().context("no stdout")?;
            BufReader::new(stdout).read_line(&mut bus.address)?;
            ensure!(!bus.address.trim().is_empty(), "private bus unavailable");
            Ok(bus)
        }
        fn connect(&self) -> Result<Connection> {
            Ok(zbus::blocking::connection::Builder::address(self.address.trim())?.build()?)
        }
    }
    #[test]
    fn logind_resume_signal() -> Result<()> {
        let bus = TestBus::start()?;
        let owner = bus.connect()?;
        owner.request_name("org.freedesktop.login1")?;
        let client = bus.connect()?;
        let (tx, rx) = mpsc::sync_channel(2);
        let listener = watch_resume(&client, tx)?;
        for sleeping in [true, false] {
            owner.emit_signal(
                None::<&str>,
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
                "PrepareForSleep",
                &sleeping,
            )?;
        }
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2))?,
            Message::Resumed(_)
        ));
        client.close()?;
        listener
            .join()
            .map_err(|_| anyhow::anyhow!("resume listener panicked"))?;
        assert!(rx.try_recv().is_err());
        Ok(())
    }
    #[test]
    fn rapid_focus_switches_send_the_final_page_as_one_frame() -> Result<()> {
        let cfg: Config = serde_json::from_str(
            r#"{"profiles":{"default":{"keys":{"GRID_7":{"title":"Settings"}}},"kitty":{"match":{"wm_class":"kitty"},"keys":{"GRID_4":{"title":"paste"}}},"firefox":{"match":{"wm_class":"firefox"},"keys":{"GRID_8":{"title":"Zoom Reset"}}}}}"#,
        )?;
        let mut state = State::new(cfg);
        let mut screen = Screen::default();
        let now = Instant::now();
        let mut pending = state.paint_job(now);
        for _ in 0..5 {
            screen.update(pending.take(), false, |_| Ok(()))?;
            for app in ["kitty", "firefox", "other", "kitty", "firefox"] {
                state.handle(Message::Focus(app.into(), String::new()));
                if let Some(job) = state.paint_job(now) {
                    pending = Some(job);
                }
            }
        }
        let expected = render::screen_frame(&state.cfg.profiles["firefox"], 0)?;
        let mut sent = Vec::new();
        screen.update(pending, false, |frame| {
            sent.push(frame.to_vec());
            Ok(())
        })?;
        assert_eq!(sent, [expected]);
        Ok(())
    }
    #[test]
    fn resume_repaints_current_page_and_recovers_from_partial_write() -> Result<()> {
        let cfg: Config = serde_json::from_str(
            r#"{"profiles":{"default":{},"firefox":{"match":{"wm_class":"firefox"},"extra_pages":[{"GRID_8":{"title":"Zoom Reset"}}]}}}"#,
        )?;
        let mut state = State::new(cfg);
        let now = Instant::now();
        let later = now + RESUME_SETTLE;
        let mut screen = Screen::default();
        screen.update(state.paint_job(now), true, |_| Ok(()))?;
        state.handle(Message::Resumed(now));
        assert!(state.paint_job(later - Duration::from_millis(1)).is_none());
        let (cfg, profile, page) = state
            .paint_job(later)
            .context("same profile needs repaint")?;
        assert_eq!((profile.as_str(), page), ("default", 0));
        screen.update(Some((cfg, profile, page)), false, |tiles| {
            assert_eq!(image::load_from_memory(tiles)?.width(), 434);
            Ok(())
        })?;
        assert!(state.paint_job(later).is_none());

        state.handle(Message::Resumed(later));
        state.handle(Message::Focus("firefox".into(), String::new()));
        state.handle(Message::Press(Button::Next));
        let expected = render::screen_frame(&state.cfg.profiles["firefox"], 1)?;
        screen.update(state.paint_job(later), false, |tiles| {
            assert_eq!(tiles, expected);
            Ok(())
        })?;
        let due = later + RESUME_SETTLE;
        let mut device = Vec::new();
        let result = screen.update(state.paint_job(due), false, |tiles| {
            device.extend_from_slice(&tiles[..tiles.len() / 2]);
            Err(std::io::Error::from(std::io::ErrorKind::NotConnected).into())
        });
        assert!(result.is_err());
        assert_ne!(device, expected);
        screen.update(state.paint_job(due), true, |tiles| {
            device = tiles.to_vec();
            Ok(())
        })?;
        assert_eq!(device, expected);
        assert!(state.paint_job(due).is_none());
        Ok(())
    }
    #[test]
    fn focus_owner() -> Result<()> {
        let bus = TestBus::start()?;
        let connect = || bus.connect();
        let owner = connect()?;
        owner.request_name(KWIN)?;
        let other = connect()?;
        let server = connect()?;
        let (tx, rx) = mpsc::sync_channel(1);
        server
            .object_server()
            .at("/org/logimap/Focus1", Focus(tx))?;
        server.request_name_with_flags(BUS, zbus::fdo::RequestNameFlags::DoNotQueue.into())?;
        assert!(
            other
                .request_name_with_flags(BUS, zbus::fdo::RequestNameFlags::DoNotQueue.into())
                .is_err()
        );
        let send = |conn: &Connection| {
            Proxy::new(conn, BUS, "/org/logimap/Focus1", BUS)?
                .call::<_, _, ()>("Notify", &("app", "resource", "title", 42i32))
        };
        assert!(send(&other).is_err());
        send(&owner)?;
        assert!(matches!(rx.try_recv(),Ok(Message::Focus(c,t)) if c=="app"&&t=="title"));
        Ok(())
    }
}
