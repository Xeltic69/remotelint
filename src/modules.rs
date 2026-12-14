//! Module index for cross-module following: finds the ModuleScript a
//! `require(...)` call refers to, inside the scanned tree only.
//!
//! The index knows every scanned script by an instance-like path (folders
//! and script name, lower-cased; `init.luau` is its folder). A `require`
//! argument such as `script.Parent.Shop`, `script.Parent.Parent.Services.Shop`,
//! `ReplicatedStorage.Shared.Shop`, `"./Shop"` is turned into a list of names
//! and matched against those paths: exactly (relative to the requiring
//! script) or by the longest unique tail. An ambiguous name resolves to
//! nothing, so a wrong module is never followed. Modules are read and parsed
//! only when an analysis needs them (see `analyze::ModuleInfo`).

use crate::analyze::ModuleInfo;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Largest module that is parsed for following (generated data tables are
/// not worth the time).
const MAX_MODULE_BYTES: usize = 512 * 1024;

/// Where an indexed script's source comes from.
enum Origin {
    File(PathBuf),
    Inline(Arc<str>),
}

struct Entry {
    /// Lower-cased instance-like path; the last name is the script itself.
    path: Vec<String>,
    /// Path shown in messages.
    shown: String,
    origin: Origin,
}

/// Scripts of one scan root (or of one place file) that `require` can reach.
#[derive(Default)]
pub struct ModuleIndex {
    entries: Vec<Entry>,
    by_name: HashMap<String, Vec<usize>>,
    parsed: Mutex<HashMap<usize, Option<Arc<ModuleInfo>>>>,
    /// Identifier words of every script and the scripts that contain them,
    /// built on first use (see [`ModuleIndex::word_used_elsewhere`]).
    words: OnceLock<HashMap<String, Vec<usize>>>,
}

/// The requiring script, for resolving relative `require` paths.
pub struct ModCtx<'a> {
    pub index: &'a ModuleIndex,
    /// Instance-like path of the requiring script (see [`script_path`]).
    pub script: Vec<String>,
    /// Lower-cased names of the folders between the project root and the
    /// scan root (see [`outer_dirs`]).
    pub outer: Vec<String>,
}

/// Names of the folders from the project root (the nearest ancestor with a
/// `.git`, not included) down to `base`, lower-cased. Without a `.git` above
/// `base`, only the name of `base` itself. Used so that a finding is graded
/// the same whichever folder of a project is scanned.
pub fn outer_dirs(base: &Path) -> Vec<String> {
    let abs = std::fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
    let mut chain = Vec::new();
    let mut cur = Some(abs.as_path());
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            chain.reverse();
            return chain;
        }
        if let Some(n) = dir.file_name() {
            chain.push(n.to_string_lossy().to_ascii_lowercase());
        }
        if chain.len() > 12 {
            break;
        }
        cur = dir.parent();
    }
    chain.truncate(1);
    chain
}

/// Instance-like path of a file below `base`: folder names and the script
/// name without `.lua`/`.luau`/`.server`/`.client`; `init` stands for its folder.
pub fn script_path(base: &Path, file: &Path) -> Vec<String> {
    let rel = file.strip_prefix(base).unwrap_or(file);
    let mut parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    if let Some(last) = parts.pop() {
        let mut name = last.as_str();
        for ext in [".luau", ".lua"] {
            if let Some(n) = name.strip_suffix(ext) {
                name = n;
                break;
            }
        }
        for ext in [".server", ".client", ".module"] {
            if let Some(n) = name.strip_suffix(ext) {
                name = n;
                break;
            }
        }
        if name != "init" && !name.is_empty() {
            parts.push(name.to_string());
        }
    }
    parts
}

fn is_luau_file(p: &Path) -> bool {
    matches!(
        p.extension().and_then(|e| e.to_str()),
        Some("lua") | Some("luau")
    )
}

impl ModuleIndex {
    /// Index the Luau files of a scan root.
    pub fn from_files(base: &Path, files: &[PathBuf]) -> ModuleIndex {
        let mut idx = ModuleIndex::default();
        for f in files.iter().filter(|f| is_luau_file(f)) {
            let path = script_path(base, f);
            let shown = f
                .strip_prefix(base)
                .unwrap_or(f)
                .to_string_lossy()
                .replace('\\', "/");
            idx.add(path, shown, Origin::File(f.clone()));
        }
        idx
    }

    /// Index the scripts of a place or model file: instance names and source.
    pub fn from_scripts(scripts: impl IntoIterator<Item = (Vec<String>, String)>) -> ModuleIndex {
        let mut idx = ModuleIndex::default();
        for (names, source) in scripts {
            let path: Vec<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
            let shown = names.join(".");
            idx.add(path, shown, Origin::Inline(Arc::from(source)));
        }
        idx
    }

    fn add(&mut self, path: Vec<String>, shown: String, origin: Origin) {
        let Some(name) = path.last().cloned() else {
            return;
        };
        let id = self.entries.len();
        self.entries.push(Entry {
            path,
            shown,
            origin,
        });
        self.by_name.entry(name).or_default().push(id);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Entry id of the script at `path`, if it is indexed.
    pub fn id_of(&self, path: &[String]) -> Option<usize> {
        let name = path.last()?;
        self.by_name
            .get(name)?
            .iter()
            .copied()
            .find(|i| self.entries[*i].path == path)
    }

    pub(crate) fn shown(&self, id: usize) -> &str {
        &self.entries[id].shown
    }

    pub(crate) fn path(&self, id: usize) -> &[String] {
        &self.entries[id].path
    }

    pub(crate) fn source(&self, id: usize) -> Option<Arc<str>> {
        match &self.entries.get(id)?.origin {
            Origin::Inline(s) => Some(s.clone()),
            Origin::File(p) => {
                if std::fs::metadata(p).ok()?.len() as usize > MAX_MODULE_BYTES {
                    return None;
                }
                let bytes = std::fs::read(p).ok()?;
                Some(Arc::from(String::from_utf8_lossy(&bytes).as_ref()))
            }
        }
    }

    /// Whether a script other than the one at `own` mentions the identifier
    /// `word` (a function name called from another file). Reads every indexed
    /// script once, on the first call.
    pub(crate) fn word_used_elsewhere(&self, word: &str, own: &[String]) -> bool {
        let words = self.words.get_or_init(|| {
            let mut map: HashMap<String, Vec<usize>> = HashMap::new();
            for id in 0..self.entries.len() {
                let Some(src) = self.source(id) else { continue };
                let mut seen = std::collections::HashSet::new();
                for w in src.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                    if !w.is_empty() && seen.insert(w) {
                        map.entry(w.to_string()).or_default().push(id);
                    }
                }
            }
            map
        });
        let own_id = self.id_of(own);
        words
            .get(word)
            .is_some_and(|ids| ids.iter().any(|i| Some(*i) != own_id))
    }

    /// The parsed module `id`, parsed once for the whole scan.
    pub(crate) fn info(&self, id: usize) -> Option<Arc<ModuleInfo>> {
        if let Some(hit) = self.parsed.lock().ok()?.get(&id) {
            return hit.clone();
        }
        let parsed = self
            .source(id)
            .and_then(|src| ModuleInfo::parse(&src, id, self.shown(id), self.path(id)))
            .map(Arc::new);
        self.parsed.lock().ok()?.insert(id, parsed.clone());
        parsed
    }

    /// The module a `require` argument (lower-cased source text, for example
    /// `script.parent.shop` or `replicatedstorage.shared:waitforchild("shop")`)
    /// refers to, seen from the script at `from`.
    pub fn resolve(&self, from: &[String], require_text: &str) -> Option<usize> {
        let (anchor, names) = parse_require(require_text)?;
        let last = names.last()?;
        let candidates = self.by_name.get(last)?;
        // Relative to the requiring script: exact path.
        if let Anchor::Script { up } = anchor
            && let Some(base) = from.len().checked_sub(up)
        {
            let mut want: Vec<String> = from[..base].to_vec();
            want.extend(names.iter().cloned());
            if let Some(id) = candidates
                .iter()
                .copied()
                .find(|i| self.entries[*i].path == want)
            {
                return Some(id);
            }
        }
        // Otherwise the candidates whose path ends with the longest tail of
        // the names; ambiguity resolves to nothing.
        let mut best: Option<(usize, Vec<usize>)> = None;
        for &i in candidates {
            let tail = common_tail(&self.entries[i].path, &names);
            match &mut best {
                Some((n, ids)) if *n == tail => ids.push(i),
                Some((n, _)) if *n > tail => {}
                _ => best = Some((tail, vec![i])),
            }
        }
        match best {
            Some((_, ids)) if ids.len() == 1 => Some(ids[0]),
            // Several modules share the name: prefer the one nearest to the
            // requiring script (longest common folder prefix), if unique.
            Some((_, ids)) => {
                let near: Vec<(usize, usize)> = ids
                    .iter()
                    .map(|i| (common_prefix(&self.entries[*i].path, from), *i))
                    .collect();
                let top = near.iter().map(|(n, _)| *n).max()?;
                let mut tops = near.iter().filter(|(n, _)| *n == top);
                let first = tops.next()?;
                (tops.next().is_none() && top > 0).then_some(first.1)
            }
            None => None,
        }
    }
}

fn common_tail(path: &[String], names: &[String]) -> usize {
    path.iter()
        .rev()
        .zip(names.iter().rev())
        .take_while(|(a, b)| a == b)
        .count()
}

fn common_prefix(a: &[String], b: &[String]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

enum Anchor {
    /// `script` followed by `up` times `.Parent`; the first name is a child
    /// of that instance. (`script.Parent.Shop`: up = 1.)
    Script { up: usize },
    /// A service, `game`, a string path or anything else: matched by tail.
    Other,
}

/// Names of a `require` argument and what they hang off.
fn parse_require(text: &str) -> Option<(Anchor, Vec<String>)> {
    let t = text.trim();
    // String paths: "./shop", "../shared/shop", "@self/shop", "@pkg/shop".
    if let Some(inner) = t
        .strip_prefix(['"', '\''])
        .and_then(|s| s.strip_suffix(['"', '\'']))
    {
        let mut up = 0usize;
        let mut names = Vec::new();
        for seg in inner.split('/') {
            match seg {
                "" | "." | "@self" => {}
                ".." => up += 1,
                s if s.starts_with('@') => {}
                s => names.push(strip_ext(s).to_string()),
            }
        }
        // A string path is relative to the requiring script's folder.
        return (!names.is_empty()).then_some((Anchor::Script { up: up + 1 }, names));
    }
    // Instance paths: split into identifiers, dropping accessor calls.
    let mut up = 0usize;
    let mut anchor_script = false;
    let mut names: Vec<String> = Vec::new();
    for tok in t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == ' ')) {
        let tok = tok.trim();
        if tok.is_empty() {
            continue;
        }
        match tok {
            "game" | "workspace" | "getservice" | "waitforchild" | "findfirstchild" => {}
            "script" if names.is_empty() && !anchor_script => anchor_script = true,
            "parent" if names.is_empty() && anchor_script => up += 1,
            "parent" => {
                names.pop();
            }
            s => names.push(s.to_string()),
        }
    }
    if names.is_empty() {
        return None;
    }
    if anchor_script {
        Some((Anchor::Script { up }, names))
    } else {
        Some((Anchor::Other, names))
    }
}

fn strip_ext(s: &str) -> &str {
    s.strip_suffix(".luau")
        .or_else(|| s.strip_suffix(".lua"))
        .unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idx(paths: &[&str]) -> ModuleIndex {
        ModuleIndex::from_scripts(paths.iter().map(|p| {
            (
                p.split('/').map(str::to_string).collect::<Vec<_>>(),
                String::new(),
            )
        }))
    }

    fn path(p: &str) -> Vec<String> {
        p.split('/').map(str::to_ascii_lowercase).collect()
    }

    #[test]
    fn script_paths() {
        let base = Path::new("/g");
        assert_eq!(
            script_path(base, Path::new("/g/src/Shop.server.luau")),
            ["src", "shop"]
        );
        assert_eq!(
            script_path(base, Path::new("/g/src/Shop/init.lua")),
            ["src", "shop"]
        );
    }

    #[test]
    fn relative_and_service_paths() {
        let i = idx(&[
            "ServerScriptService/Shop/Logic",
            "ServerScriptService/Shop/Main",
            "ReplicatedStorage/Shared/Util",
            "ServerScriptService/Other/Util",
        ]);
        let from = path("ServerScriptService/Shop/Main");
        // script.Parent.Logic
        let got = i.resolve(&from, "script.parent.logic").unwrap();
        assert_eq!(i.path(got), path("ServerScriptService/Shop/Logic"));
        // Tail match through a service.
        let got = i.resolve(&from, "replicatedstorage.shared.util").unwrap();
        assert_eq!(i.path(got), path("ReplicatedStorage/Shared/Util"));
        // Two `Util` modules: `Util` alone is ambiguous when equally far.
        let got = i.resolve(
            &from,
            "replicatedstorage:waitforchild(\"shared\"):waitforchild(\"util\")",
        );
        assert!(got.is_some());
        // Unknown module.
        assert!(i.resolve(&from, "script.parent.missing").is_none());
    }

    #[test]
    fn ambiguous_names_resolve_to_nothing() {
        let i = idx(&["A/Util", "B/Util", "C/Main"]);
        assert!(i.resolve(&path("C/Main"), "script.parent.util").is_none());
        assert!(
            i.resolve(&path("C/Main"), "serverscriptservice.util")
                .is_none()
        );
    }

    #[test]
    fn string_paths() {
        let i = idx(&["src/Shop", "src/lib/Shop"]);
        let got = i.resolve(&path("src/Main"), "\"./shop\"").unwrap();
        assert_eq!(i.path(got), path("src/Shop"));
    }
}
