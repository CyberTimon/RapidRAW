use crate::catalog::index::{self, roots, rows};
use crate::catalog::jobs::Job;
use crate::library::file_ops::write_file_atomic;
use crate::library::listing::virtual_path;
use crate::library::sidecars::parse_virtual_path;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Display;
use std::path::Path;
use std::sync::{Condvar, Mutex, PoisonError};
use tauri::Emitter;

const FILE_NAME: &str = "keywords.json";
const SEGMENT: char = '\u{1f}';
const RECENT_KEPT: usize = 50;

static STORE: Mutex<Option<Stored>> = Mutex::new(None);
static EDITING: Mutex<()> = Mutex::new(());
static PENDING: Mutex<usize> = Mutex::new(0);
static IDLE: Condvar = Condvar::new();

pub(crate) fn text(e: impl Display) -> String {
    e.to_string()
}

pub(crate) fn unavailable() -> String {
    "The library is not available".to_string()
}

pub fn nfc(text: &str) -> String {
    if text.is_ascii() {
        return text.to_string();
    }
    tokenizers::NormalizedString::from(text)
        .nfc()
        .get()
        .to_string()
}

pub fn fold(name: &str) -> String {
    let lower = name.to_lowercase();
    if lower.is_ascii() { lower } else { nfc(&lower) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KeywordFlags {
    pub include_on_export: bool,
    pub export_parents: bool,
    pub export_synonyms: bool,
    pub private: bool,
    pub container: bool,
    pub person: bool,
}

impl Default for KeywordFlags {
    fn default() -> Self {
        KeywordFlags {
            include_on_export: true,
            export_parents: true,
            export_synonyms: true,
            private: false,
            container: false,
            person: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct StoredKeyword {
    pub path: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub synonyms: Vec<String>,
    #[serde(default)]
    pub flags: KeywordFlags,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Stored {
    keywords: Vec<StoredKeyword>,
    recent: Vec<Vec<String>>,
}

pub fn path_key(path: &[String]) -> String {
    path.iter()
        .map(|segment| fold(segment))
        .collect::<Vec<_>>()
        .join(&SEGMENT.to_string())
}

fn under(path: &[String], prefix: &[String]) -> bool {
    path.len() >= prefix.len() && path_key(&path[..prefix.len()]) == path_key(prefix)
}

pub fn clean_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty() && !name.contains(['\n', '\r', '\t', '|', SEGMENT])).then(|| nfc(name))
}

#[derive(Clone, Debug, Default)]
pub struct Moves(Vec<(Vec<String>, Option<Vec<String>>)>);

impl Moves {
    pub fn single(from: Vec<String>, to: Option<Vec<String>>) -> Moves {
        Moves(vec![(from, to)])
    }

    pub fn push(&mut self, from: Vec<String>, to: Option<Vec<String>>) {
        self.0.push((from, to));
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn target(&self, path: &[String]) -> Option<Option<Vec<String>>> {
        self.0
            .iter()
            .filter(|(from, _)| under(path, from))
            .max_by_key(|(from, _)| from.len())
            .map(|(from, to)| {
                to.as_ref()
                    .map(|to| to.iter().chain(&path[from.len()..]).cloned().collect())
            })
    }
}

fn remap(list: &mut Vec<Vec<String>>, moves: &Moves) {
    if !list.iter().any(|path| moves.target(path).is_some()) {
        return;
    }
    let mut out: Vec<Vec<String>> = Vec::with_capacity(list.len());
    for path in list.drain(..) {
        let mapped = moves.target(&path).unwrap_or(Some(path));
        if let Some(mapped) = mapped
            && !out.iter().any(|known| path_key(known) == path_key(&mapped))
        {
            out.push(mapped);
        }
    }
    *list = out;
}

pub fn rewrite_lists(
    keywords: &mut Vec<Vec<String>>,
    from_ai: &mut Vec<Vec<String>>,
    moves: &Moves,
    adds: &[Vec<String>],
    ai_adds: &[Vec<String>],
) {
    let mut own: Vec<Vec<String>> = keywords
        .iter()
        .filter(|path| !from_ai.contains(path))
        .chain(adds)
        .cloned()
        .collect();
    for path in adds.iter().chain(ai_adds) {
        if !keywords.contains(path) {
            keywords.push(path.clone());
        }
    }
    for path in ai_adds {
        if !from_ai.contains(path) {
            from_ai.push(path.clone());
        }
    }
    remap(keywords, moves);
    remap(from_ai, moves);
    remap(&mut own, moves);
    from_ai.retain(|path| !own.contains(path));
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub synonyms: Vec<String>,
    pub flags: KeywordFlags,
    pub path: Vec<String>,
    pub children: Vec<String>,
}

#[derive(Default)]
pub struct Tree {
    pub nodes: BTreeMap<String, Node>,
}

impl Tree {
    pub fn at(&self, path: &[String]) -> Option<&Node> {
        self.nodes.get(&path_key(path))
    }

    pub fn resolve_flat(&self, name: &str) -> Option<&Node> {
        let folded = fold(name);
        let mut found = None;
        for node in self.nodes.values() {
            if node.flags.container {
                continue;
            }
            let hit = fold(&node.name) == folded
                || node.synonyms.iter().any(|other| fold(other) == folded);
            if hit {
                if found.is_some() {
                    return None;
                }
                found = Some(node);
            }
        }
        found
    }

    fn sorted(&self, ids: &[String]) -> Vec<String> {
        let mut ids = ids.to_vec();
        ids.sort_by_key(|id| {
            (
                self.nodes
                    .get(id)
                    .map(|n| n.name.to_lowercase())
                    .unwrap_or_default(),
                id.clone(),
            )
        });
        ids
    }

    pub fn roots(&self) -> Vec<String> {
        let top: Vec<String> = self
            .nodes
            .values()
            .filter(|node| node.parent.is_none())
            .map(|node| node.id.clone())
            .collect();
        self.sorted(&top)
    }

    fn add(&mut self, path: &[String]) {
        for depth in 1..=path.len() {
            let prefix = &path[..depth];
            let id = path_key(prefix);
            if self.nodes.contains_key(&id) {
                continue;
            }
            let parent = (depth > 1).then(|| path_key(&path[..depth - 1]));
            if let Some(parent) = parent
                .as_ref()
                .and_then(|parent| self.nodes.get_mut(parent))
            {
                parent.children.push(id.clone());
            }
            self.nodes.insert(
                id.clone(),
                Node {
                    id,
                    name: prefix[depth - 1].clone(),
                    parent,
                    synonyms: Vec::new(),
                    flags: KeywordFlags::default(),
                    path: prefix.to_vec(),
                    children: Vec::new(),
                },
            );
        }
    }

    fn build(stored: &Stored, used: impl IntoIterator<Item = Vec<String>>) -> Tree {
        let mut tree = Tree::default();
        for keyword in &stored.keywords {
            tree.add(&keyword.path);
        }
        for path in used {
            tree.add(&path);
        }
        for keyword in &stored.keywords {
            if let Some(node) = tree.nodes.get_mut(&path_key(&keyword.path)) {
                node.synonyms = keyword.synonyms.clone();
                node.flags = keyword.flags;
            }
        }
        let ids: Vec<String> = tree.nodes.keys().cloned().collect();
        for id in ids {
            let children = tree.sorted(&tree.nodes[&id].children);
            if let Some(node) = tree.nodes.get_mut(&id) {
                node.children = children;
            }
        }
        tree
    }
}

fn store_path() -> Option<std::path::PathBuf> {
    crate::catalog::data_dir().map(|dir| dir.join(FILE_NAME))
}

fn with_store<T>(f: impl FnOnce(&mut Stored) -> T) -> T {
    let mut guard = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    let stored = guard.get_or_insert_with(|| {
        let Some(path) = store_path() else {
            return Stored::default();
        };
        let loaded = match std::fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Stored::default(),
            Err(e) => Err(e.to_string()),
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(text),
        };
        loaded.unwrap_or_else(|e| {
            log::warn!("Keyword store {} is unreadable: {}", path.display(), e);
            if let Err(e) = std::fs::copy(&path, path.with_extension("json.damaged")) {
                log::warn!("Could not keep a copy of the keyword store: {}", e);
            }
            Stored::default()
        })
    });
    f(stored)
}

fn change<T>(f: impl FnOnce(&mut Stored) -> T) -> Result<T, String> {
    let path = store_path().ok_or_else(unavailable)?;
    let result = with_store(|stored| {
        let result = f(stored);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(text)?;
        }
        let bytes = serde_json::to_vec_pretty(stored).map_err(text)?;
        write_file_atomic(&path, &bytes).map_err(text)?;
        Ok::<T, String>(result)
    })?;
    crate::catalog::export_keywords::invalidate();
    Ok(result)
}

fn stored_entry<'a>(stored: &'a mut Stored, path: &[String]) -> &'a mut StoredKeyword {
    let key = path_key(path);
    match stored
        .keywords
        .iter()
        .position(|keyword| path_key(&keyword.path) == key)
    {
        Some(at) => &mut stored.keywords[at],
        None => {
            stored.keywords.push(StoredKeyword {
                path: path.to_vec(),
                ..StoredKeyword::default()
            });
            stored.keywords.last_mut().expect("just pushed")
        }
    }
}

const LIBRARY_KEYWORDS: &str =
    "SELECT i.keywords FROM images i JOIN files f ON f.file_id = i.file_id
  JOIN dirs d ON d.dir_id = f.dir_id JOIN roots r ON r.root_id = d.root_id
  WHERE i.keywords IS NOT NULL AND r.kind = 'library'";

fn used_counts() -> Result<HashMap<String, (Vec<String>, u64)>, String> {
    let Some(index) = index::get() else {
        return Ok(HashMap::new());
    };
    index::barrier();
    index
        .read(|conn| {
            let mut counts: HashMap<String, (Vec<String>, u64)> = HashMap::new();
            let mut statement = conn.prepare_cached(LIBRARY_KEYWORDS)?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let text: String = row.get(0)?;
                let mut seen = HashSet::new();
                for path in rows::decode_paths(Some(&text)) {
                    for depth in 1..=path.len() {
                        let key = path_key(&path[..depth]);
                        if seen.insert(key.clone()) {
                            counts
                                .entry(key)
                                .or_insert_with(|| (path[..depth].to_vec(), 0))
                                .1 += 1;
                        }
                    }
                }
            }
            Ok(counts)
        })
        .map_err(text)
}

pub fn read_tree() -> Result<Tree, String> {
    let counts = used_counts()?;
    let stored = with_store(|stored| stored.clone());
    Ok(Tree::build(
        &stored,
        counts.into_values().map(|(path, _)| path),
    ))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    pub id: String,
    pub name: String,
    pub path: Vec<String>,
    pub synonyms: Vec<String>,
    pub flags: KeywordFlags,
    pub count: u64,
    pub children: Vec<TreeNode>,
}

fn tree_node(tree: &Tree, id: &str, counts: &HashMap<String, (Vec<String>, u64)>) -> TreeNode {
    let node = &tree.nodes[id];
    TreeNode {
        id: node.id.clone(),
        name: node.name.clone(),
        path: node.path.clone(),
        synonyms: node.synonyms.clone(),
        flags: node.flags,
        count: counts.get(&node.id).map_or(0, |c| c.1),
        children: node
            .children
            .iter()
            .map(|child| tree_node(tree, child, counts))
            .collect(),
    }
}

pub fn tree_nodes() -> Result<Vec<TreeNode>, String> {
    let counts = used_counts()?;
    let stored = with_store(|stored| stored.clone());
    let tree = Tree::build(&stored, counts.values().map(|(path, _)| path.clone()));
    Ok(tree
        .roots()
        .iter()
        .map(|id| tree_node(&tree, id, &counts))
        .collect())
}

pub fn adopt_spelling(paths: &[Vec<String>]) -> Result<(), String> {
    let mut changed: Vec<&[String]> = with_store(|stored| {
        paths
            .iter()
            .flat_map(|path| (1..=path.len()).map(move |depth| &path[..depth]))
            .filter(|prefix| {
                stored.keywords.iter().any(|keyword| {
                    under(&keyword.path, prefix)
                        && keyword.path[prefix.len() - 1] != prefix[prefix.len() - 1]
                })
            })
            .collect()
    });
    if changed.is_empty() {
        return Ok(());
    }
    let counts = used_counts()?;
    changed.retain(|prefix| !counts.contains_key(&path_key(prefix)));
    if changed.is_empty() {
        return Ok(());
    }
    change(|stored| {
        for prefix in changed {
            for keyword in &mut stored.keywords {
                if under(&keyword.path, prefix) {
                    keyword.path[prefix.len() - 1].clone_from(&prefix[prefix.len() - 1]);
                }
            }
        }
    })
}

pub fn note_added(paths: Vec<Vec<String>>) {
    if paths.is_empty() {
        return;
    }
    let result = change(|stored| {
        for path in paths.iter().rev() {
            let key = path_key(path);
            stored.recent.retain(|recent| path_key(recent) != key);
            stored.recent.insert(0, path.clone());
            if !stored
                .keywords
                .iter()
                .any(|keyword| path_key(&keyword.path) == key)
            {
                stored.keywords.push(StoredKeyword {
                    path: path.clone(),
                    ..StoredKeyword::default()
                });
            }
        }
        stored.recent.truncate(RECENT_KEPT);
    });
    if let Err(e) = result {
        log::warn!("Keyword list not updated: {}", e);
    }
    crate::catalog::changed("keywords");
}

pub fn stored_paths() -> Vec<Vec<String>> {
    with_store(|stored| {
        stored
            .keywords
            .iter()
            .map(|keyword| keyword.path.clone())
            .collect()
    })
}

pub fn recent(limit: usize) -> Vec<Vec<String>> {
    with_store(|stored| stored.recent.iter().take(limit).cloned().collect())
}

pub fn set_entries(entries: Vec<StoredKeyword>) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    change(|stored| {
        for keyword in entries {
            let entry = stored_entry(stored, &keyword.path);
            entry.synonyms = keyword.synonyms;
            entry.flags = keyword.flags;
        }
    })?;
    crate::catalog::changed("keywords");
    Ok(())
}

pub(crate) fn emit_job(
    kind: &str,
    id: &str,
    label: &str,
    state: &str,
    current: usize,
    total: usize,
) {
    if let Some(app) = crate::catalog::app() {
        let _ = app.emit(
            "library-job",
            serde_json::json!({
                "id": id, "kind": kind, "label": label, "state": state,
                "current": current, "total": total,
            }),
        );
    }
}

const PHOTO_KEYWORDS: &str = "SELECT r.mount_path, d.rel_path, f.name, i.copy_tag, i.keywords
  FROM images i JOIN files f ON f.file_id = i.file_id JOIN dirs d ON d.dir_id = f.dir_id
  JOIN roots r ON r.root_id = d.root_id WHERE i.keywords IS NOT NULL";

type Affected = Vec<(String, Vec<Vec<String>>, Vec<Vec<String>>)>;

fn affected(moves: &Moves) -> Result<Affected, String> {
    let index = index::get().ok_or_else(unavailable)?;
    index::barrier();
    index
        .read(|conn| {
            let mut found = Vec::new();
            let mut statement = conn.prepare_cached(PHOTO_KEYWORDS)?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let keywords: String = row.get(4)?;
                let all = rows::decode_paths(Some(&keywords));
                let mut matched = Vec::new();
                let mut added = Vec::new();
                for path in &all {
                    let Some(target) = moves.target(path) else {
                        continue;
                    };
                    matched.push(path.clone());
                    if let Some(target) = target
                        && !all.contains(&target)
                        && !added.contains(&target)
                    {
                        added.push(target);
                    }
                }
                if matched.is_empty() {
                    continue;
                }
                let mount: String = row.get(0)?;
                let rel: String = row.get(1)?;
                let name: String = row.get(2)?;
                let tag: String = row.get(3)?;
                let source = roots::dir_path(Path::new(&mount), &rel).join(name);
                found.push((
                    virtual_path(&source.to_string_lossy(), &tag),
                    matched,
                    added,
                ));
            }
            Ok(found)
        })
        .map_err(text)
}

fn rewrite_photo(path: &str, moves: &Moves) {
    let (source, sidecar) = parse_virtual_path(path);
    if !source.exists() {
        return;
    }
    crate::metadata::xmp::adopt_changes(&source, &sidecar);
    let updated = crate::metadata::sidecar::update_sidecar(&sidecar, &source, |metadata| {
        rewrite_lists(
            &mut metadata.meta.keywords,
            &mut metadata.meta.from_ai,
            moves,
            &[],
            &[],
        );
    });
    match updated {
        Ok(_) => crate::metadata::xmp::schedule_keyword_rewrite(&source, &sidecar),
        Err(e) => log::warn!("Keyword change skipped {}: {}", path, e),
    }
}

fn editing() -> std::sync::MutexGuard<'static, ()> {
    let guard = EDITING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut pending = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
    while *pending > 0 {
        pending = IDLE.wait(pending).unwrap_or_else(PoisonError::into_inner);
    }
    guard
}

struct Rewriting;

impl Drop for Rewriting {
    fn drop(&mut self) {
        *PENDING.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        IDLE.notify_all();
    }
}

fn in_background(label: String, work: impl FnOnce(&Job) + Send + 'static) {
    *PENDING.lock().unwrap_or_else(PoisonError::into_inner) += 1;
    let rewriting = Rewriting;
    std::thread::spawn(move || {
        let _rewriting = rewriting;
        let job = Job::start("keywordRewrite", label);
        work(&job);
        drop(job);
        crate::catalog::changed("keywords");
    });
}

fn rewrite_photos(paths: Affected, moves: Moves, label: String) {
    if paths.is_empty() {
        crate::catalog::changed("keywords");
        return;
    }
    in_background(label, move |job| {
        let total = paths.len();
        for (done, (path, ..)) in paths.iter().enumerate() {
            if job.cancelled() {
                break;
            }
            rewrite_photo(path, &moves);
            job.progress(done + 1, total);
        }
    });
}

fn remap_store(stored: &mut Stored, moves: &Moves) {
    let mut moved: Vec<StoredKeyword> = Vec::new();
    stored
        .keywords
        .retain(|keyword| match moves.target(&keyword.path) {
            None => true,
            Some(target) => {
                if let Some(path) = target {
                    moved.push(StoredKeyword {
                        path,
                        ..keyword.clone()
                    });
                }
                false
            }
        });
    for keyword in moved {
        let key = path_key(&keyword.path);
        let existed = stored
            .keywords
            .iter()
            .any(|known| path_key(&known.path) == key);
        let entry = stored_entry(stored, &keyword.path);
        for synonym in keyword.synonyms {
            if !entry.synonyms.contains(&synonym) {
                entry.synonyms.push(synonym);
            }
        }
        if !existed {
            entry.flags = keyword.flags;
        }
    }
    for (_, to) in &moves.0 {
        if let Some(to) = to {
            stored_entry(stored, to);
        }
    }
    for recent in stored.recent.iter_mut() {
        if let Some(target) = moves.target(recent) {
            *recent = target.unwrap_or_default();
        }
    }
    stored.recent.retain(|recent| !recent.is_empty());
}

fn apply_move(from: Vec<String>, to: Option<Vec<String>>, label: String) -> Result<(), String> {
    let moves = Moves::single(from, to);
    let photos = affected(&moves)?;
    change(|stored| remap_store(stored, &moves))?;
    rewrite_photos(photos, moves, label);
    Ok(())
}

pub fn move_now(moves: &Moves) -> Result<(), String> {
    if moves.is_empty() {
        return Ok(());
    }
    let _editing = editing();
    let photos = affected(moves)?;
    change(|stored| remap_store(stored, moves))?;
    for (path, ..) in photos {
        rewrite_photo(&path, moves);
    }
    crate::catalog::changed("keywords");
    Ok(())
}

fn node_path(tree: &Tree, id: &str) -> Result<Vec<String>, String> {
    tree.nodes
        .get(id)
        .map(|node| node.path.clone())
        .ok_or_else(|| "This keyword no longer exists".to_string())
}

fn free(tree: &Tree, path: &[String], except: &str) -> Result<(), String> {
    match tree.at(path) {
        Some(node) if node.id != except => {
            Err(format!("A keyword named {} already exists here", node.name))
        }
        _ => Ok(()),
    }
}

fn named(name: &str) -> Result<String, String> {
    clean_name(name).ok_or_else(|| "Keyword names cannot be empty or contain |".to_string())
}

fn child_path(tree: &Tree, parent: Option<&str>, name: String) -> Result<Vec<String>, String> {
    let mut path = match parent {
        Some(parent) => node_path(tree, parent)?,
        None => Vec::new(),
    };
    path.push(name);
    Ok(path)
}

#[derive(Serialize)]
pub struct CreatedKeyword {
    id: String,
    created: bool,
}

pub fn create_keyword(parent: Option<String>, name: &str) -> Result<CreatedKeyword, String> {
    let tree = read_tree()?;
    let path = child_path(&tree, parent.as_deref(), named(name)?)?;
    if let Some(node) = tree.at(&path) {
        return Ok(CreatedKeyword {
            id: node.id.clone(),
            created: false,
        });
    }
    change(|stored| {
        stored_entry(stored, &path);
    })?;
    crate::catalog::changed("keywords");
    Ok(CreatedKeyword {
        id: path_key(&path),
        created: true,
    })
}

pub fn rename_keyword(id: String, name: &str) -> Result<String, String> {
    let _editing = editing();
    let tree = read_tree()?;
    let from = node_path(&tree, &id)?;
    let mut to = from.clone();
    *to.last_mut().ok_or_else(unavailable)? = named(name)?;
    if to == from {
        return Ok(id);
    }
    free(&tree, &to, &id)?;
    apply_move(from, Some(to.clone()), name.to_string())?;
    Ok(path_key(&to))
}

pub fn move_keyword(id: String, parent: Option<String>) -> Result<String, String> {
    let _editing = editing();
    let tree = read_tree()?;
    let from = node_path(&tree, &id)?;
    let name = from.last().cloned().ok_or_else(unavailable)?;
    let to = child_path(&tree, parent.as_deref(), name.clone())?;
    if under(&to, &from) {
        return Err("A keyword cannot be moved into itself".to_string());
    }
    if path_key(&to) == path_key(&from) {
        return Ok(id);
    }
    free(&tree, &to, &id)?;
    apply_move(from, Some(to.clone()), name)?;
    Ok(path_key(&to))
}

pub fn merge_keyword(id: String, into: String) -> Result<DeletedKeyword, String> {
    let _editing = editing();
    let tree = read_tree()?;
    let from = node_path(&tree, &id)?;
    let to = node_path(&tree, &into)?;
    if under(&to, &from) {
        return Err("A keyword cannot be merged into its own child".to_string());
    }
    let label = to.last().cloned().unwrap_or_default();
    remove_keyword(from, Some(to), label)
}

#[derive(Serialize, Deserialize)]
pub struct DeletedKeyword {
    entries: Vec<StoredKeyword>,
    created: Vec<Vec<String>>,
    photos: Affected,
}

pub fn delete_keyword(id: String) -> Result<DeletedKeyword, String> {
    let _editing = editing();
    let tree = read_tree()?;
    let from = node_path(&tree, &id)?;
    let label = from.last().cloned().unwrap_or_default();
    remove_keyword(from, None, label)
}

fn remove_keyword(
    from: Vec<String>,
    to: Option<Vec<String>>,
    label: String,
) -> Result<DeletedKeyword, String> {
    let entries = with_store(|stored| {
        stored
            .keywords
            .iter()
            .filter(|keyword| {
                under(&keyword.path, &from)
                    || to.as_ref().is_some_and(|to| under(&keyword.path, to))
            })
            .cloned()
            .collect()
    });
    let moves = Moves::single(from, to);
    let photos = affected(&moves)?;
    let created = change(|stored| {
        let before: HashSet<String> = stored
            .keywords
            .iter()
            .map(|keyword| path_key(&keyword.path))
            .collect();
        remap_store(stored, &moves);
        stored
            .keywords
            .iter()
            .filter(|keyword| !before.contains(&path_key(&keyword.path)))
            .map(|keyword| keyword.path.clone())
            .collect()
    })?;
    rewrite_photos(photos.clone(), moves, label);
    Ok(DeletedKeyword {
        entries,
        created,
        photos,
    })
}

fn restore_keyword(deleted: DeletedKeyword) -> Result<(), String> {
    let _editing = editing();
    if !deleted.created.is_empty() {
        change(|stored| {
            stored
                .keywords
                .retain(|keyword| !deleted.created.contains(&keyword.path))
        })?;
    }
    set_entries(deleted.entries)?;
    let label = deleted
        .photos
        .iter()
        .flat_map(|(_, paths, _)| paths)
        .next()
        .and_then(|path| path.last().cloned())
        .unwrap_or_default();
    in_background(label, move |job| {
        let total = deleted.photos.len();
        for (done, (path, keywords, added)) in deleted.photos.iter().enumerate() {
            let (source, sidecar) = parse_virtual_path(path);
            if source.exists() {
                let updated =
                    crate::metadata::sidecar::update_sidecar(&sidecar, &source, |metadata| {
                        metadata
                            .meta
                            .keywords
                            .retain(|keyword| !added.contains(keyword));
                        for keyword in keywords {
                            if !metadata.meta.keywords.contains(keyword) {
                                metadata.meta.keywords.push(keyword.clone());
                            }
                        }
                    });
                match updated {
                    Ok(_) => crate::metadata::xmp::schedule_keyword_rewrite(&source, &sidecar),
                    Err(e) => log::warn!("Keyword restore skipped {}: {}", path, e),
                }
            }
            job.progress(done + 1, total);
        }
    });
    Ok(())
}

fn clean_list(list: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in list {
        if let Some(name) = clean_name(&item)
            && !out.iter().any(|known| fold(known) == fold(&name))
        {
            out.push(name);
        }
    }
    out
}

fn set_entry(id: String, update: impl FnOnce(&mut StoredKeyword)) -> Result<(), String> {
    let tree = read_tree()?;
    let path = node_path(&tree, &id)?;
    change(|stored| update(stored_entry(stored, &path)))?;
    crate::catalog::changed("keywords");
    Ok(())
}

#[derive(Debug, Default, PartialEq)]
struct ListEntry {
    path: Vec<String>,
    synonyms: Vec<String>,
    container: bool,
}

fn parse_list(text: &str) -> Vec<ListEntry> {
    let mut entries: Vec<ListEntry> = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut at_depth: Vec<usize> = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let depth = line.chars().take_while(|c| *c == '\t').count();
        let content = line[depth..].trim();
        if content.is_empty() {
            continue;
        }
        if let Some(synonym) = content.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let level = depth.min(at_depth.len());
            if let Some(synonym) = clean_name(synonym)
                && level >= 1
                && let Some(&entry) = at_depth.get(level - 1)
                && !entries[entry].synonyms.contains(&synonym)
            {
                entries[entry].synonyms.push(synonym);
            }
            continue;
        }
        let (name, container) = match content.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            Some(name) => (name, true),
            None => (content, false),
        };
        let Some(name) = clean_name(name) else {
            continue;
        };
        let depth = depth.min(stack.len());
        stack.truncate(depth);
        at_depth.truncate(depth);
        stack.push(name);
        at_depth.push(entries.len());
        entries.push(ListEntry {
            path: stack.clone(),
            synonyms: Vec::new(),
            container,
        });
    }
    entries
}

fn write_list(tree: &Tree, ids: &[String], depth: usize, out: &mut String) {
    for id in ids {
        let node = &tree.nodes[id];
        let indent = "\t".repeat(depth);
        if node.flags.container || !node.flags.include_on_export {
            out.push_str(&format!("{}[{}]\n", indent, node.name));
        } else {
            out.push_str(&format!("{}{}\n", indent, node.name));
        }
        for synonym in &node.synonyms {
            out.push_str(&format!("{}\t{{{}}}\n", indent, synonym));
        }
        write_list(tree, &node.children, depth + 1, out);
    }
}

fn import_list(text: &str) -> Result<usize, String> {
    let entries = parse_list(text);
    let tree = read_tree()?;
    let fresh = entries
        .iter()
        .filter(|entry| tree.at(&entry.path).is_none())
        .count();
    change(|stored| {
        for entry in entries {
            let keyword = stored_entry(stored, &entry.path);
            for synonym in entry.synonyms {
                if !keyword.synonyms.contains(&synonym) {
                    keyword.synonyms.push(synonym);
                }
            }
            if entry.container {
                keyword.flags.container = true;
                keyword.flags.include_on_export = false;
            }
        }
    })?;
    crate::catalog::changed("keywords");
    Ok(fresh)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(text)?
}

#[tauri::command]
pub async fn keyword_tree() -> Result<Vec<TreeNode>, String> {
    blocking(tree_nodes).await
}

#[tauri::command]
pub async fn keyword_create(
    parent: Option<String>,
    name: String,
) -> Result<CreatedKeyword, String> {
    blocking(move || create_keyword(parent, &name)).await
}

#[tauri::command]
pub async fn keyword_rename(id: String, name: String) -> Result<String, String> {
    blocking(move || rename_keyword(id, &name)).await
}

#[tauri::command]
pub async fn keyword_move(id: String, parent: Option<String>) -> Result<String, String> {
    blocking(move || move_keyword(id, parent)).await
}

#[tauri::command]
pub async fn keyword_merge(id: String, into: String) -> Result<DeletedKeyword, String> {
    blocking(move || merge_keyword(id, into)).await
}

#[tauri::command]
pub async fn keyword_delete(id: String) -> Result<DeletedKeyword, String> {
    blocking(move || delete_keyword(id)).await
}

#[tauri::command]
pub async fn keyword_restore(deleted: DeletedKeyword) -> Result<(), String> {
    blocking(move || restore_keyword(deleted)).await
}

#[tauri::command]
pub async fn keyword_set_synonyms(id: String, list: Vec<String>) -> Result<(), String> {
    blocking(move || set_entry(id, |entry| entry.synonyms = clean_list(list))).await
}

#[tauri::command]
pub async fn keyword_set_flags(id: String, flags: KeywordFlags) -> Result<(), String> {
    blocking(move || set_entry(id, |entry| entry.flags = flags)).await
}

#[tauri::command]
pub async fn keyword_export_list(path: String) -> Result<(), String> {
    blocking(move || {
        let tree = read_tree()?;
        let mut out = String::new();
        write_list(&tree, &tree.roots(), 0, &mut out);
        std::fs::write(&path, out).map_err(text)
    })
    .await
}

#[tauri::command]
pub async fn keyword_import_list(path: String) -> Result<usize, String> {
    blocking(move || {
        let bytes = std::fs::read(&path).map_err(text)?;
        import_list(&String::from_utf8_lossy(&bytes))
    })
    .await
}
