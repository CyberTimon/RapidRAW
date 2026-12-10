//! Fixes the Wayland/Nvidia startup failure in Tauri v2 apps without giving up
//! hardware acceleration (`Gdk-Message: Error 71 (Protocol error)`).
//!
//! Inlined from `tauri-plugin-wayland-nvidia-quirk` 0.1.0 (Apache-2.0,
//! <https://github.com/arsalan-anwari/tauri-plugin-wayland-nvidia-quirk>),
//! which pins `gtk = "0.18"` and therefore cannot coexist with the gtk 0.19
//! that tauri 2.13 pulls in. The fix itself is a one-time workaround: force a
//! GL paint context on each window before its first frame, so GTK never
//! attaches a shared-memory buffer the Nvidia driver rejects.
//!
//! Environment overrides: `TAURI_WAYLAND_NVIDIA_QUIRK=0` disables,
//! `=1` forces, `TAURI_WAYLAND_NVIDIA_QUIRK_VERBOSE=1` logs decisions.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use tauri::{AppHandle, Manager, Runtime, WebviewWindow};

/// The display server the process decided it is talking to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionType {
    /// A Wayland session, where the bug lives.
    Wayland,
    /// An X11 session, including XWayland.
    X11,
    /// Nothing in the environment said either way.
    Unknown,
}

/// Why the quirk decided to stay out of the way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NotAffectedReason {
    /// The session is X11, or no display server could be identified.
    NotWayland,
    /// No GPU bound to the `nvidia` kernel driver drives the display.
    NotNvidia,
}

/// What the quirk did, for diagnostics and bug reports.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Status {
    /// Nothing has run yet.
    NotRun,
    /// A GL paint context was forced on at least one window.
    Applied {
        /// PCI vendor of the GPU that made this system a match, e.g. `0x10de`.
        gpu: String,
        /// Kernel driver bound to it, e.g. `nvidia`.
        driver: String,
        /// The display server that was detected.
        session: SessionType,
    },
    /// This system does not have the bug.
    NotAffected {
        /// Which check ruled this system out.
        reason: NotAffectedReason,
    },
    /// An environment variable told the quirk to stand down.
    Overridden {
        /// The variable and value that switched the quirk off, e.g.
        /// `WEBKIT_DISABLE_DMABUF_RENDERER=1`.
        by: String,
    },
    /// The system matched but GDK would not hand over a GL context.
    Failed {
        /// What GDK reported.
        error: String,
    },
}

/// Failure to apply the quirk to a specific window.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum QuirkError {
    /// Tauri could not hand back the underlying `gtk::ApplicationWindow`.
    Window(String),
    /// `gdk_window_create_gl_context()` failed.
    GlContext(String),
}

impl fmt::Display for QuirkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QuirkError::Window(e) => write!(f, "no GTK window for this Tauri window: {e}"),
            QuirkError::GlContext(e) => write!(f, "no GL context for the window: {e}"),
        }
    }
}

impl std::error::Error for QuirkError {}

const DRM_ROOT: &str = "/sys/class/drm";
/// NVIDIA's PCI vendor id.
const NVIDIA_VENDOR: u32 = 0x10de;

static DECISION: OnceLock<Decision> = OnceLock::new();
static VERBOSE: OnceLock<bool> = OnceLock::new();
static STATUS: RwLock<Status> = RwLock::new(Status::NotRun);

/// What the quirk should do.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Decision {
    Apply {
        gpu: String,
        driver: String,
        session: SessionType,
    },
    NotAffected(NotAffectedReason),
    Overridden(String),
}

/// The environment the decision is made from.
#[derive(Debug, Clone, Default)]
struct Env {
    gdk_backend: Option<String>,
    xdg_session_type: Option<String>,
    wayland_display: Option<String>,
    wayland_socket: Option<String>,
    display: Option<String>,
    webkit_disable_dmabuf: Option<String>,
    prime_offload: Option<String>,
    force: Option<String>,
    verbose: Option<String>,
}

impl Env {
    fn from_process() -> Self {
        let get = |k: &str| std::env::var(k).ok();
        Self {
            gdk_backend: get("GDK_BACKEND"),
            xdg_session_type: get("XDG_SESSION_TYPE"),
            wayland_display: get("WAYLAND_DISPLAY"),
            wayland_socket: get("WAYLAND_SOCKET"),
            display: get("DISPLAY"),
            webkit_disable_dmabuf: get("WEBKIT_DISABLE_DMABUF_RENDERER"),
            prime_offload: get("__NV_PRIME_RENDER_OFFLOAD"),
            force: get("TAURI_WAYLAND_NVIDIA_QUIRK"),
            verbose: get("TAURI_WAYLAND_NVIDIA_QUIRK_VERBOSE"),
        }
    }

    fn is_verbose(&self) -> bool {
        matches!(self.verbose.as_deref(), Some("1"))
    }
}

/// A GPU as `/sys/class/drm` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Gpu {
    card: String,
    vendor: Option<u32>,
    driver: Option<String>,
    /// `boot_vga` or `boot_display`: this is the GPU driving the session.
    primary: bool,
}

impl Gpu {
    fn is_nvidia(&self) -> bool {
        self.vendor == Some(NVIDIA_VENDOR) && self.driver.as_deref() == Some("nvidia")
    }
}

/// Parses `GDK_BACKEND` into the backend GDK will actually pick.
fn parse_gdk_backend(list: Option<&str>) -> Option<SessionType> {
    for item in list?.split(',') {
        match item.trim() {
            "wayland" => return Some(SessionType::Wayland),
            "x11" => return Some(SessionType::X11),
            _ => continue,
        }
    }
    None
}

/// `GDK_BACKEND` outranks everything, because it is what GDK and WebKitGTK act
/// on. `XDG_SESSION_TYPE` comes next, then the socket variables, which are all
/// that is left when the process inherited no session environment.
fn session_type(env: &Env) -> SessionType {
    if let Some(session) = parse_gdk_backend(env.gdk_backend.as_deref()) {
        return session;
    }
    match env.xdg_session_type.as_deref() {
        Some("wayland") => return SessionType::Wayland,
        Some("x11") => return SessionType::X11,
        _ => {}
    }
    if env.wayland_display.is_some() || env.wayland_socket.is_some() {
        return SessionType::Wayland;
    }
    if env.display.is_some() {
        return SessionType::X11;
    }
    SessionType::Unknown
}

/// Reads a `/sys` file, trimming the trailing newline.
fn read_sysfs(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
}

/// The kernel driver bound to a card, from the `device/driver` symlink.
fn driver_name(card: &Path) -> Option<String> {
    std::fs::read_link(card.join("device/driver"))
        .ok()?
        .file_name()?
        .to_str()
        .map(str::to_string)
}

/// Enumerates GPUs under a `/sys/class/drm` style directory.
fn enumerate_gpus(drm_root: &Path) -> Vec<Gpu> {
    let Ok(entries) = std::fs::read_dir(drm_root) else {
        return Vec::new();
    };

    let mut gpus: Vec<Gpu> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !name.starts_with("card") || name.contains('-') {
                return None;
            }
            let path: PathBuf = entry.path();
            let vendor = read_sysfs(&path.join("device/vendor"))
                .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
            let primary = read_sysfs(&path.join("device/boot_vga")).as_deref() == Some("1")
                || read_sysfs(&path.join("device/boot_display")).as_deref() == Some("1");
            Some(Gpu {
                card: name,
                vendor,
                driver: driver_name(&path),
                primary,
            })
        })
        .collect();

    gpus.sort_by(|a, b| a.card.cmp(&b.card));
    gpus
}

/// Picks the NVIDIA GPU that matters, if there is one.
fn nvidia_target(gpus: &[Gpu], prime_offload: bool) -> Option<&Gpu> {
    let no_primary_marked = !gpus.iter().any(|gpu| gpu.primary);
    if prime_offload || no_primary_marked {
        return gpus.iter().find(|gpu| gpu.is_nvidia());
    }
    gpus.iter().find(|gpu| gpu.primary && gpu.is_nvidia())
}

/// The whole decision, from inputs a test can fabricate.
fn decide(env: &Env, drm_root: &Path) -> Decision {
    match env.force.as_deref() {
        Some("0") => {
            return Decision::Overridden("TAURI_WAYLAND_NVIDIA_QUIRK=0".to_string());
        }
        Some("1") => {
            let gpus = enumerate_gpus(drm_root);
            let target = nvidia_target(&gpus, env.prime_offload.is_some());
            return Decision::Apply {
                gpu: target
                    .and_then(|gpu| gpu.vendor)
                    .map_or_else(|| "unknown".to_string(), |v| format!("{v:#06x}")),
                driver: target
                    .and_then(|gpu| gpu.driver.clone())
                    .unwrap_or_else(|| "unknown".to_string()),
                session: session_type(env),
            };
        }
        _ => {}
    }

    // taking WebKit off the GL path already avoids the bad frame, and the two
    // workarounds together are more disruptive than either alone
    if env.webkit_disable_dmabuf.as_deref() == Some("1") {
        return Decision::Overridden("WEBKIT_DISABLE_DMABUF_RENDERER=1".to_string());
    }

    let session = session_type(env);
    if session != SessionType::Wayland {
        return Decision::NotAffected(NotAffectedReason::NotWayland);
    }

    let gpus = enumerate_gpus(drm_root);
    match nvidia_target(&gpus, env.prime_offload.is_some()) {
        Some(gpu) => Decision::Apply {
            gpu: gpu
                .vendor
                .map_or_else(|| "unknown".to_string(), |vendor| format!("{vendor:#06x}")),
            driver: gpu.driver.clone().unwrap_or_else(|| "unknown".to_string()),
            session,
        },
        None => Decision::NotAffected(NotAffectedReason::NotNvidia),
    }
}

/// Detection runs once per process; nothing it reads changes while we run.
fn decision() -> &'static Decision {
    DECISION.get_or_init(|| decide(&Env::from_process(), Path::new(DRM_ROOT)))
}

fn verbose() -> bool {
    *VERBOSE.get_or_init(|| Env::from_process().is_verbose())
}

fn log(message: &str) {
    if verbose() {
        eprintln!("wayland-nvidia-quirk: {message}");
    }
}

fn set_status(status: Status) {
    if let Ok(mut slot) = STATUS.write() {
        *slot = status;
    }
}

/// What the quirk decided and whether it worked.
pub fn status() -> Status {
    STATUS
        .read()
        .map(|slot| slot.clone())
        .unwrap_or(Status::NotRun)
}

/// What the detection matched on, carried to whichever window arrives first.
#[derive(Clone)]
struct Matched {
    gpu: String,
    driver: String,
    session: SessionType,
}

impl Matched {
    fn status(&self) -> Status {
        Status::Applied {
            gpu: self.gpu.clone(),
            driver: self.driver.clone(),
            session: self.session,
        }
    }
}

/// Runs once at startup, before Tauri creates the configured windows.
pub fn setup<R: Runtime>(app: &AppHandle<R>) {
    match decision() {
        Decision::Overridden(by) => {
            log(&format!("standing down, {by} is set"));
            set_status(Status::Overridden { by: by.clone() });
        }
        Decision::NotAffected(reason) => {
            log(&format!("not affected ({reason:?}), nothing to do"));
            set_status(Status::NotAffected { reason: *reason });
        }
        Decision::Apply {
            gpu,
            driver,
            session,
        } => {
            log(&format!(
                "affected system (gpu {gpu}, driver {driver}, session {session:?}), forcing an early GL context"
            ));
            let matched = Matched {
                gpu: gpu.clone(),
                driver: driver.clone(),
                session: *session,
            };
            watch_application_windows(&matched);

            // nothing here yet in the normal case; harmless if a window was
            // built before setup ran
            for (label, window) in app.webview_windows() {
                match apply(&window) {
                    Ok(()) => log(&format!("window {label:?}: already open, armed directly")),
                    Err(error) => log(&format!("window {label:?}: {error}")),
                }
            }
        }
    }
}

/// Arms every window the process will ever open, at the only moment that is
/// both early enough and reliable.
fn watch_application_windows(matched: &Matched) {
    use gtk::gio;
    use gtk::prelude::*;

    let Some(application) = gio::Application::default() else {
        let error = "no GtkApplication in this process".to_string();
        log(&format!("cannot watch for windows: {error}"));
        set_status(Status::Failed { error });
        return;
    };
    let application = match application.downcast::<gtk::Application>() {
        Ok(application) => application,
        Err(_) => {
            let error = "the default GApplication is not a GtkApplication".to_string();
            log(&format!("cannot watch for windows: {error}"));
            set_status(Status::Failed { error });
            return;
        }
    };

    let matched = matched.clone();
    application.connect_window_added(move |application, window| {
        // tao sets the title after construction, so there is nothing to name
        // the window by yet; its position in the application is all we have
        let nth = application.windows().len();
        match force_paint_gl_context(window, &matched) {
            Ok(()) => log(&format!("window {nth}: armed before its first frame")),
            Err(error) => log(&format!("window {nth}: {error}")),
        }
    });
}

/// Applies the quirk fix to one window.
fn apply<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), QuirkError> {
    let matched = match decision() {
        Decision::Overridden(by) => {
            set_status(Status::Overridden { by: by.clone() });
            return Ok(());
        }
        Decision::NotAffected(reason) => {
            set_status(Status::NotAffected { reason: *reason });
            return Ok(());
        }
        Decision::Apply {
            gpu,
            driver,
            session,
        } => Matched {
            gpu: gpu.clone(),
            driver: driver.clone(),
            session: *session,
        },
    };

    let gtk_window = match window.gtk_window() {
        Ok(gtk_window) => gtk_window,
        Err(error) => {
            let error = QuirkError::Window(error.to_string());
            set_status(Status::Failed {
                error: error.to_string(),
            });
            return Err(error);
        }
    };

    force_paint_gl_context(&gtk_window, &matched)
}

/// GTK picks GL or shared memory per frame based on whether the window already
/// has a paint GL context. Creating one up front makes every frame a GL frame,
/// so the shared memory buffer the compositor rejects is never attached.
fn force_paint_gl_context<W>(window: &W, matched: &Matched) -> Result<(), QuirkError>
where
    W: gtk::glib::object::IsA<gtk::Widget>,
{
    use gtk::prelude::*;

    if window.is_realized() {
        return record(create_gl_context(window), matched);
    }

    // "realize" is G_SIGNAL_RUN_FIRST, so the GdkWindow exists by the time this
    // runs, and it still lands before the first frame
    let matched = matched.clone();
    window.connect_realize(move |window| {
        if let Err(error) = record(create_gl_context(window), &matched) {
            log(&format!("on realize: {error}"));
        }
    });
    Ok(())
}

fn record(result: Result<(), QuirkError>, matched: &Matched) -> Result<(), QuirkError> {
    match &result {
        Ok(()) => set_status(matched.status()),
        Err(error) => set_status(Status::Failed {
            error: error.to_string(),
        }),
    }
    result
}

fn create_gl_context<W>(window: &W) -> Result<(), QuirkError>
where
    W: gtk::glib::object::IsA<gtk::Widget>,
{
    use gtk::prelude::*;

    let gdk_window = window
        .window()
        .ok_or_else(|| QuirkError::Window("the widget has no GdkWindow".to_string()))?;

    // the returned context is dropped straight away; only the paint context
    // this forces GDK to create as a side effect matters
    gdk_window
        .create_gl_context()
        .map_err(|error| QuirkError::GlContext(error.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wayland_env() -> Env {
        Env {
            xdg_session_type: Some("wayland".into()),
            ..Default::default()
        }
    }

    #[test]
    fn gdk_backend_first_recognized_entry_wins() {
        assert_eq!(parse_gdk_backend(None), None);
        assert_eq!(parse_gdk_backend(Some("")), None);
        assert_eq!(parse_gdk_backend(Some("*")), None);
        assert_eq!(
            parse_gdk_backend(Some("wayland")),
            Some(SessionType::Wayland)
        );
        assert_eq!(parse_gdk_backend(Some("x11")), Some(SessionType::X11));
        assert_eq!(
            parse_gdk_backend(Some("wayland,x11")),
            Some(SessionType::Wayland)
        );
        assert_eq!(
            parse_gdk_backend(Some("x11,wayland")),
            Some(SessionType::X11)
        );
        assert_eq!(
            parse_gdk_backend(Some(" wayland , x11 ")),
            Some(SessionType::Wayland)
        );
    }

    #[test]
    fn gdk_backend_outranks_session_type() {
        let env = Env {
            gdk_backend: Some("x11".into()),
            xdg_session_type: Some("wayland".into()),
            ..Default::default()
        };
        assert_eq!(session_type(&env), SessionType::X11);
    }

    #[test]
    fn socket_variables_cover_a_scrubbed_environment() {
        let env = Env {
            wayland_display: Some("wayland-0".into()),
            ..Default::default()
        };
        assert_eq!(session_type(&env), SessionType::Wayland);

        let env = Env {
            wayland_socket: Some("7".into()),
            ..Default::default()
        };
        assert_eq!(session_type(&env), SessionType::Wayland);

        assert_eq!(session_type(&Env::default()), SessionType::Unknown);
    }

    #[test]
    fn display_alone_means_x11() {
        let env = Env {
            display: Some(":0".into()),
            ..Default::default()
        };
        assert_eq!(session_type(&env), SessionType::X11);
    }

    struct FakeDrm(PathBuf);

    impl FakeDrm {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "wayland-nvidia-quirk-{}-{}-{name}",
                std::process::id(),
                name.len()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn card(&self, name: &str, vendor: &str, driver: Option<&str>, primary: bool) -> &Self {
            let device = self.0.join(name).join("device");
            std::fs::create_dir_all(&device).unwrap();
            std::fs::write(device.join("vendor"), format!("{vendor}\n")).unwrap();
            if primary {
                std::fs::write(device.join("boot_vga"), "1\n").unwrap();
            }
            if let Some(driver) = driver {
                let target = self.0.join("drivers").join(driver);
                std::fs::create_dir_all(&target).unwrap();
                std::os::unix::fs::symlink(&target, device.join("driver")).unwrap();
            }
            self
        }

        fn connector(&self, name: &str) -> &Self {
            std::fs::create_dir_all(self.0.join(name)).unwrap();
            self
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for FakeDrm {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn enumerates_cards_and_ignores_connectors() {
        let drm = FakeDrm::new("enum");
        drm.card("card1", "0x10de", Some("nvidia"), true)
            .connector("card1-DP-1")
            .connector("renderD128");

        let gpus = enumerate_gpus(drm.path());
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].card, "card1");
        assert_eq!(gpus[0].vendor, Some(0x10de));
        assert_eq!(gpus[0].driver.as_deref(), Some("nvidia"));
        assert!(gpus[0].primary);
    }

    #[test]
    fn missing_drm_directory_is_not_a_panic() {
        assert!(enumerate_gpus(Path::new("/nonexistent/drm")).is_empty());
    }

    #[test]
    fn nouveau_is_not_a_match() {
        let drm = FakeDrm::new("nouveau");
        drm.card("card0", "0x10de", Some("nouveau"), true);
        assert_eq!(
            decide(&wayland_env(), drm.path()),
            Decision::NotAffected(NotAffectedReason::NotNvidia)
        );
    }

    #[test]
    fn amd_is_not_a_match() {
        let drm = FakeDrm::new("amd");
        drm.card("card0", "0x1002", Some("amdgpu"), true);
        assert_eq!(
            decide(&wayland_env(), drm.path()),
            Decision::NotAffected(NotAffectedReason::NotNvidia)
        );
    }

    #[test]
    fn nvidia_on_wayland_is_a_match() {
        let drm = FakeDrm::new("nv");
        drm.card("card1", "0x10de", Some("nvidia"), true);
        assert_eq!(
            decide(&wayland_env(), drm.path()),
            Decision::Apply {
                gpu: "0x10de".into(),
                driver: "nvidia".into(),
                session: SessionType::Wayland,
            }
        );
    }

    #[test]
    fn nvidia_on_x11_is_left_alone() {
        let drm = FakeDrm::new("x11");
        drm.card("card1", "0x10de", Some("nvidia"), true);
        let env = Env {
            xdg_session_type: Some("x11".into()),
            ..Default::default()
        };
        assert_eq!(
            decide(&env, drm.path()),
            Decision::NotAffected(NotAffectedReason::NotWayland)
        );
    }

    #[test]
    fn hybrid_laptop_rendering_on_the_igpu_is_left_alone() {
        let drm = FakeDrm::new("hybrid");
        drm.card("card0", "0x8086", Some("i915"), true).card(
            "card1",
            "0x10de",
            Some("nvidia"),
            false,
        );
        assert_eq!(
            decide(&wayland_env(), drm.path()),
            Decision::NotAffected(NotAffectedReason::NotNvidia)
        );
    }

    #[test]
    fn hybrid_laptop_under_prime_offload_is_a_match() {
        let drm = FakeDrm::new("prime");
        drm.card("card0", "0x8086", Some("i915"), true).card(
            "card1",
            "0x10de",
            Some("nvidia"),
            false,
        );
        let env = Env {
            prime_offload: Some("1".into()),
            ..wayland_env()
        };
        assert!(matches!(decide(&env, drm.path()), Decision::Apply { .. }));
    }

    #[test]
    fn no_primary_marked_falls_back_to_any_nvidia() {
        let drm = FakeDrm::new("noprimary");
        drm.card("card1", "0x10de", Some("nvidia"), false);
        assert!(matches!(
            decide(&wayland_env(), drm.path()),
            Decision::Apply { .. }
        ));
    }

    #[test]
    fn quirk_can_be_switched_off() {
        let drm = FakeDrm::new("off");
        drm.card("card1", "0x10de", Some("nvidia"), true);
        let env = Env {
            force: Some("0".into()),
            ..wayland_env()
        };
        assert_eq!(
            decide(&env, drm.path()),
            Decision::Overridden("TAURI_WAYLAND_NVIDIA_QUIRK=0".to_string())
        );
    }

    #[test]
    fn quirk_can_be_forced_on_undetected_hardware() {
        let drm = FakeDrm::new("on");
        let env = Env {
            force: Some("1".into()),
            ..Default::default()
        };
        assert!(matches!(decide(&env, drm.path()), Decision::Apply { .. }));
    }

    #[test]
    fn dmabuf_override_wins_over_detection() {
        let drm = FakeDrm::new("dmabuf");
        drm.card("card1", "0x10de", Some("nvidia"), true);
        let env = Env {
            webkit_disable_dmabuf: Some("1".into()),
            ..wayland_env()
        };
        assert_eq!(
            decide(&env, drm.path()),
            Decision::Overridden("WEBKIT_DISABLE_DMABUF_RENDERER=1".to_string())
        );
    }

    #[test]
    fn explicit_on_beats_the_dmabuf_override() {
        let drm = FakeDrm::new("bothflags");
        drm.card("card1", "0x10de", Some("nvidia"), true);
        let env = Env {
            force: Some("1".into()),
            webkit_disable_dmabuf: Some("1".into()),
            ..wayland_env()
        };
        assert!(matches!(decide(&env, drm.path()), Decision::Apply { .. }));
    }
}
