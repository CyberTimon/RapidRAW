use crate::catalog::keywords::{KeywordFlags, Node, Tree};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

static GENERATION: AtomicU64 = AtomicU64::new(0);
static RULES: RwLock<Option<(u64, Arc<Tree>)>> = RwLock::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeywordTarget {
    Export,
    Sidecar,
}

fn push_unique(list: &mut Vec<String>, value: &str) {
    if !value.is_empty() && !list.iter().any(|existing| existing == value) {
        list.push(value.to_string());
    }
}

fn push_term(list: &mut Vec<String>, name: &str, node: Option<&Node>, flags: KeywordFlags) {
    push_unique(list, name);
    if flags.export_synonyms
        && let Some(node) = node
    {
        for synonym in &node.synonyms {
            push_unique(list, synonym.trim());
        }
    }
}

pub fn invalidate() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
}

pub fn rules() -> Option<Arc<Tree>> {
    let generation = GENERATION.load(Ordering::SeqCst);
    if let Some((cached, tree)) = RULES
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        && *cached == generation
    {
        return Some(tree.clone());
    }
    let tree = Arc::new(crate::catalog::keywords::read_tree().ok()?);
    *RULES.write().unwrap_or_else(PoisonError::into_inner) = Some((generation, tree.clone()));
    Some(tree)
}

pub fn is_private(path: &[String], tree: &Tree) -> bool {
    (1..=path.len()).any(|depth| {
        tree.at(&path[..depth])
            .is_some_and(|node| node.flags.private)
    })
}

pub fn visible(paths: &[Vec<String>], tree: &Tree) -> Vec<Vec<String>> {
    paths
        .iter()
        .filter(|path| !is_private(path, tree))
        .cloned()
        .collect()
}

pub fn withheld(paths: &[Vec<String>], tree: &Tree) -> Vec<String> {
    let mut found = Vec::new();
    for path in paths.iter().filter(|path| is_private(path, tree)) {
        let path: Vec<String> = path
            .iter()
            .map(|segment| segment.trim().to_string())
            .collect();
        for depth in 1..=path.len() {
            push_unique(&mut found, &path[depth - 1]);
            push_unique(&mut found, &path[..depth].join("|"));
            if let Some(node) = tree.at(&path[..depth]) {
                for synonym in &node.synonyms {
                    push_unique(&mut found, synonym.trim());
                }
            }
        }
    }
    found
}

pub fn synonyms(paths: &[Vec<String>], tree: &Tree) -> Vec<String> {
    let mut found = Vec::new();
    for path in paths {
        for depth in 1..=path.len() {
            if let Some(node) = tree.at(&path[..depth]) {
                for synonym in &node.synonyms {
                    push_unique(&mut found, synonym.trim());
                }
            }
        }
    }
    found
}

pub fn export_keywords(
    paths: &[Vec<String>],
    tree: &Tree,
    target: KeywordTarget,
) -> (Vec<String>, Vec<String>) {
    let mut subject = Vec::new();
    let mut hierarchical = Vec::new();
    for path in paths {
        let path: Vec<String> = path
            .iter()
            .map(|segment| segment.trim().to_string())
            .filter(|segment| !segment.is_empty())
            .collect();
        if path.is_empty() {
            continue;
        }
        let nodes: Vec<Option<&Node>> = (1..=path.len()).map(|n| tree.at(&path[..n])).collect();
        let flags: Vec<KeywordFlags> = nodes
            .iter()
            .map(|node| node.map_or_else(KeywordFlags::default, |n| n.flags))
            .collect();
        if flags.iter().any(|f| f.private) {
            continue;
        }
        let leaf = path.len() - 1;
        let exported = flags[leaf].include_on_export && !flags[leaf].container;
        if exported || target == KeywordTarget::Sidecar {
            push_unique(&mut hierarchical, &path.join("|"));
        }
        if !exported {
            continue;
        }
        push_term(&mut subject, &path[leaf], nodes[leaf], flags[leaf]);
        if flags[leaf].export_parents {
            for depth in (0..leaf).rev() {
                if flags[depth].include_on_export && !flags[depth].container {
                    push_term(&mut subject, &path[depth], nodes[depth], flags[depth]);
                }
            }
        }
    }
    (subject, hierarchical)
}
