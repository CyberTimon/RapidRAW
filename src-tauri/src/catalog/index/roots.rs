use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};
use sysinfo::{DiskKind, DiskRefreshKind, Disks};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootKind {
    Library,
    Transient,
}

impl RootKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RootKind::Library => "library",
            RootKind::Transient => "transient",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootState {
    Online,
    Offline,
}

impl RootState {
    pub fn as_str(self) -> &'static str {
        match self {
            RootState::Online => "online",
            RootState::Offline => "offline",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Root {
    pub id: String,
    pub kind: RootKind,
    pub mount: PathBuf,
    pub name: String,
    pub network: bool,
    pub rotational: bool,
    pub state: RootState,
}

impl Root {
    pub fn is_online(&self) -> bool {
        self.state == RootState::Online
    }

    pub fn is_unavailable(&self) -> bool {
        self.kind == RootKind::Library && !self.is_online()
    }
}

#[derive(Clone, Copy)]
struct VolumeInfo {
    network: bool,
    rotational: bool,
}

static LIBRARY: RwLock<Vec<Arc<Root>>> = RwLock::new(Vec::new());
static TRANSIENT: Mutex<Option<HashMap<String, Arc<Root>>>> = Mutex::new(None);
static DISKS: Mutex<Option<Vec<(PathBuf, String, bool)>>> = Mutex::new(None);
static UNLISTED: Mutex<Option<HashMap<u64, Instant>>> = Mutex::new(None);

const UNLISTED_RETRY: Duration = Duration::from_secs(10);

pub fn case_insensitive() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

pub fn name_key(name: &str) -> String {
    if case_insensitive() {
        name.to_lowercase()
    } else {
        name.to_string()
    }
}

fn normalize(path: &Path) -> String {
    let mut text = path.to_string_lossy().replace('\\', "/");
    while text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    name_key(&text)
}

pub fn root_id(mount: &Path) -> String {
    let hash = blake3::hash(normalize(mount).as_bytes()).to_hex();
    format!("root_{}", &hash[..16])
}

fn same_component(a: Component, b: Component) -> bool {
    if case_insensitive() {
        name_key(&a.as_os_str().to_string_lossy()) == name_key(&b.as_os_str().to_string_lossy())
    } else {
        a == b
    }
}

fn significant(path: &Path) -> impl Iterator<Item = Component<'_>> {
    path.components()
        .filter(|c| !matches!(c, Component::CurDir))
}

pub fn rel_under(root: &Path, path: &Path) -> Option<String> {
    let mut rest = significant(path);
    for root_component in significant(root) {
        let component = rest.next()?;
        if !same_component(root_component, component) {
            return None;
        }
    }
    let parts: Vec<String> = rest
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(parts.join("/"))
}

pub fn dir_path(mount: &Path, rel_path: &str) -> PathBuf {
    let mut path = mount.to_path_buf();
    if !rel_path.is_empty() {
        for part in rel_path.split('/') {
            path.push(part);
        }
    }
    path
}

fn known_disks() -> Vec<(PathBuf, String, bool)> {
    let mut disks = DISKS.lock().unwrap_or_else(PoisonError::into_inner);
    disks
        .get_or_insert_with(|| {
            Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_kind())
                .map(|disks| {
                    disks
                        .iter()
                        .map(|disk| {
                            (
                                disk.mount_point().to_path_buf(),
                                disk.file_system().to_string_lossy().to_lowercase(),
                                disk.kind() == DiskKind::HDD,
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
        .clone()
}

pub fn refresh_disks() {
    *DISKS.lock().unwrap_or_else(PoisonError::into_inner) = None;
    known_disks();
}

const NETWORK_FILE_SYSTEMS: &[&str] = &[
    "nfs",
    "nfs4",
    "cifs",
    "smbfs",
    "smb3",
    "afpfs",
    "webdav",
    "davfs",
    "fuse.sshfs",
    "sshfs",
    "9p",
    "ceph",
    "glusterfs",
    "fuse.rclone",
    "fuse.gvfsd-fuse",
    "autofs",
];

fn is_unc(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(
            prefix.kind(),
            std::path::Prefix::UNC(..) | std::path::Prefix::VerbatimUNC(..)
        )
    )
}

#[cfg(windows)]
fn drive_type(path: &Path) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::core::PCWSTR;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    let mut root: Vec<u16> = prefix.as_os_str().encode_wide().collect();
    root.extend(['\\' as u16, 0]);
    Some(unsafe { GetDriveTypeW(PCWSTR::from_raw(root.as_ptr())) })
}

#[cfg(windows)]
fn is_remote_drive(path: &Path) -> bool {
    const DRIVE_REMOTE: u32 = 4;
    drive_type(path) == Some(DRIVE_REMOTE)
}

#[cfg(windows)]
pub fn has_recycle_bin(path: &Path) -> bool {
    const DRIVE_FIXED: u32 = 3;
    !is_unc(path) && drive_type(path) == Some(DRIVE_FIXED)
}

pub fn on_network_drive(path: &Path) -> bool {
    is_unc(path) || is_remote_drive(path) || network_mount(path)
}

#[cfg(target_os = "linux")]
fn network_mount(path: &Path) -> bool {
    let Ok(mounts) = std::fs::read_to_string("/proc/self/mounts") else {
        return false;
    };
    mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let mount = fields
                .nth(1)?
                .replace("\\040", " ")
                .replace("\\011", "\t")
                .replace("\\012", "\n")
                .replace("\\134", "\\");
            let file_system = fields.next()?;
            rel_under(Path::new(&mount), path)?;
            Some((Path::new(&mount).components().count(), file_system))
        })
        .max_by_key(|(depth, _)| *depth)
        .is_some_and(|(_, file_system)| NETWORK_FILE_SYSTEMS.contains(&file_system))
}

#[cfg(target_os = "macos")]
fn network_mount(path: &Path) -> bool {
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if count <= 0 {
        return false;
    }
    let mut mounts: Vec<libc::statfs> = Vec::with_capacity(count as usize);
    let size = (mounts.capacity() * std::mem::size_of::<libc::statfs>()) as libc::c_int;
    let filled = unsafe { libc::getfsstat(mounts.as_mut_ptr(), size, libc::MNT_NOWAIT) };
    if filled <= 0 {
        return false;
    }
    unsafe { mounts.set_len((filled as usize).min(mounts.capacity())) };
    mounts
        .iter()
        .filter_map(|mount| {
            let on = unsafe { std::ffi::CStr::from_ptr(mount.f_mntonname.as_ptr()) };
            let on = Path::new(on.to_str().ok()?);
            rel_under(on, path)?;
            Some((
                on.components().count(),
                mount.f_flags & libc::MNT_LOCAL as u32 == 0,
            ))
        })
        .max_by_key(|(depth, _)| *depth)
        .is_some_and(|(_, remote)| remote)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn network_mount(_path: &Path) -> bool {
    false
}

#[cfg(not(windows))]
fn is_remote_drive(_path: &Path) -> bool {
    false
}

#[cfg(unix)]
fn device(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|metadata| metadata.dev())
}

#[cfg(not(unix))]
fn device(_path: &Path) -> Option<u64> {
    None
}

fn mounted_disk(path: &Path) -> Option<(PathBuf, String, bool)> {
    let best = |disks: Vec<(PathBuf, String, bool)>| {
        disks
            .into_iter()
            .filter(|(mount, _, _)| rel_under(mount, path).is_some())
            .max_by_key(|(mount, _, _)| mount.components().count())
    };
    let found = best(known_disks());
    let Some(dev) = device(path) else {
        return found;
    };
    if found
        .as_ref()
        .is_some_and(|(mount, _, _)| device(mount) == Some(dev))
    {
        return found;
    }
    let due = {
        let mut refreshed = UNLISTED.lock().unwrap_or_else(PoisonError::into_inner);
        let refreshed = refreshed.get_or_insert_with(HashMap::new);
        let due = refreshed
            .get(&dev)
            .is_none_or(|at| at.elapsed() >= UNLISTED_RETRY);
        if due {
            refreshed.insert(dev, Instant::now());
        }
        due
    };
    if !due {
        return found;
    }
    refresh_disks();
    best(known_disks())
}

fn volume_of(path: &Path) -> PathBuf {
    if cfg!(windows) {
        let mut volume = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => volume.push(component.as_os_str()),
                _ => break,
            }
        }
        if volume.as_os_str().is_empty() {
            return PathBuf::from("/");
        }
        return volume;
    }
    mounted_disk(path).map_or_else(|| PathBuf::from("/"), |(mount, _, _)| mount)
}

fn volume_info(path: &Path) -> VolumeInfo {
    if on_network_drive(path) {
        return VolumeInfo {
            network: true,
            rotational: false,
        };
    }
    match mounted_disk(path) {
        Some((_, file_system, rotational)) => VolumeInfo {
            network: NETWORK_FILE_SYSTEMS.contains(&file_system.as_str()),
            rotational,
        },
        None => VolumeInfo {
            network: false,
            rotational: false,
        },
    }
}

pub fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| {
            let text = path.to_string_lossy();
            let trimmed = text.trim_end_matches(['/', '\\']);
            if trimmed.is_empty() {
                text.into_owned()
            } else {
                trimmed.to_string()
            }
        })
}

fn make_root(mount: &Path, kind: RootKind) -> Root {
    let info = volume_info(mount);
    Root {
        id: root_id(mount),
        kind,
        mount: mount.to_path_buf(),
        name: folder_name(mount),
        network: info.network,
        rotational: info.rotational,
        state: RootState::Online,
    }
}

pub fn library_root(mount: &Path, probe_network: bool) -> Root {
    let network = on_network_drive(mount);
    let online = (probe_network || !network) && mount.is_dir();
    let info = if online && probe_network {
        volume_info(mount)
    } else {
        VolumeInfo {
            network,
            rotational: false,
        }
    };
    Root {
        id: root_id(mount),
        kind: RootKind::Library,
        mount: mount.to_path_buf(),
        name: folder_name(mount),
        network: info.network,
        rotational: info.rotational,
        state: if online {
            RootState::Online
        } else {
            RootState::Offline
        },
    }
}

pub fn set_library_roots(mut roots: Vec<Root>) -> Vec<Arc<Root>> {
    roots.retain(|root| !root.mount.as_os_str().is_empty());
    let online: Vec<String> = roots
        .iter()
        .filter(|root| root.is_online())
        .map(|root| normalize(&root.mount))
        .collect();
    roots.retain(|root| root.is_online() || !online.contains(&normalize(&root.mount)));
    roots.sort_by_key(|root| {
        (
            std::cmp::Reverse(root.mount.components().count()),
            !root.is_online(),
        )
    });
    let roots: Vec<Arc<Root>> = roots.into_iter().map(Arc::new).collect();
    *LIBRARY.write().unwrap_or_else(PoisonError::into_inner) = roots.clone();
    roots
}

pub fn configured_folders(settings: &crate::app::settings::AppSettings) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = Vec::new();
    for folder in &settings.root_folders {
        let path = PathBuf::from(folder.trim());
        if path.as_os_str().is_empty() || folders.iter().any(|known| same_path(known, &path)) {
            continue;
        }
        folders.push(path);
    }
    folders
}

pub fn reload(probe_network: bool) -> Vec<Arc<Root>> {
    if probe_network {
        refresh_disks();
    }
    let settings = super::current_settings();
    let roots = set_library_roots(
        configured_folders(&settings)
            .iter()
            .map(|mount| library_root(mount, probe_network))
            .collect(),
    );
    let registered = roots.clone();
    super::submit(roots.len().max(1), move |conn| {
        let kept: Vec<&str> = registered.iter().map(|root| root.id.as_str()).collect();
        let stale: Vec<String> = conn
            .prepare("SELECT root_id FROM roots WHERE kind = 'library'")?
            .query_map([], |row| row.get::<_, String>(0))?
            .filter_map(Result::ok)
            .filter(|id| !kept.contains(&id.as_str()))
            .collect();
        for id in stale {
            super::rows::detach_root(conn, &id)?;
        }
        super::rows::purge_detached_roots(conn)?;
        for root in &registered {
            super::rows::ensure_root(conn, root)?;
            if root.is_online() {
                super::rows::adopt_dirs(conn, &root.id, &root.mount)?;
            }
        }
        Ok(())
    });
    roots
}

pub fn library_roots() -> Vec<Arc<Root>> {
    LIBRARY
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    normalize(a) == normalize(b)
}

pub fn unavailable_root(path: &Path) -> Option<Arc<Root>> {
    let (root, _) = locate_dir(path)?;
    root.is_unavailable().then_some(root)
}

pub fn unavailable_source(source: &Path) -> Option<Arc<Root>> {
    unavailable_root(source.parent()?)
}

fn transient_root(path: &Path) -> Arc<Root> {
    let volume = volume_of(path);
    let key = normalize(&volume);
    let mut transient = TRANSIENT.lock().unwrap_or_else(PoisonError::into_inner);
    transient
        .get_or_insert_with(HashMap::new)
        .entry(key)
        .or_insert_with(|| Arc::new(make_root(&volume, RootKind::Transient)))
        .clone()
}

pub fn locate_dir(dir: &Path) -> Option<(Arc<Root>, String)> {
    if !dir.is_absolute() {
        return None;
    }
    let matched: Vec<(Arc<Root>, String)> = LIBRARY
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter_map(|root| Some((root.clone(), rel_under(&root.mount, dir)?)))
        .collect();
    if let Some(found) = matched.into_iter().next() {
        return Some(found);
    }
    let root = transient_root(dir);
    let rel = rel_under(&root.mount, dir)?;
    Some((root, rel))
}

pub fn locate_file(path: &Path) -> Option<(Arc<Root>, String, String)> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let (root, rel) = locate_dir(path.parent()?)?;
    Some((root, rel, name))
}

pub fn root_by_id(id: &str) -> Option<Arc<Root>> {
    if let Some(root) = LIBRARY
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|root| root.id == id)
    {
        return Some(root.clone());
    }
    TRANSIENT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()?
        .values()
        .find(|root| root.id == id)
        .cloned()
}

pub fn rel_join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{}/{}", parent, name)
    }
}

pub fn rel_parent(rel_path: &str) -> Option<&str> {
    if rel_path.is_empty() {
        return None;
    }
    Some(rel_path.rsplit_once('/').map_or("", |(parent, _)| parent))
}
