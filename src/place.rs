//! Roblox place and model files: `.rbxl` / `.rbxm` (binary) and `.rbxlx` /
//! `.rbxmx` (XML), decoded with the rbx-dom crates
//! ([rojo-rbx/rbx-dom](https://github.com/rojo-rbx/rbx-dom)).
//!
//! [`extract_scripts`] decodes a file and returns every `Script`,
//! `LocalScript` and `ModuleScript` with its source and the facts needed to
//! decide where it runs; [`classify`] makes that decision like the Roblox
//! runtime does (see the README section "Place and model files"):
//!
//! * `LocalScript`: client only.
//! * `Script` with `RunContext` `Client` (2): client; `Plugin` (3): Studio
//!   plugins only; `Server` (1): server, in any location; `Legacy` (0, the
//!   default): server only, and only in server containers such as Workspace
//!   and ServerScriptService. Such a Script can never run on a client, so it
//!   is scanned wherever it is stored (one in ServerStorage or
//!   ReplicatedStorage is usually cloned into Workspace at runtime), which
//!   matches the "`*.server.lua(u)` is never skipped" rule for Rojo layouts.
//! * `ModuleScript`: runs where it is required. Inside a `Script` or
//!   `LocalScript` it belongs to that script; next to a server `Script`
//!   (sharing an ancestor below the top-level instance, e.g. a StarterPack
//!   Tool) it is server code; otherwise by service:
//!   ServerScriptService / ServerStorage are server, StarterPlayer /
//!   StarterGui / StarterPack / ReplicatedFirst are client, everything else
//!   (ReplicatedStorage, Workspace, ...) is shared and goes through the same
//!   folder-name heuristics as a Rojo `$path` that is not mounted under a
//!   client or server service.
//!
//! Roblox references: [script types and locations](https://create.roblox.com/docs/scripting/locations),
//! [`Enum.RunContext`](https://create.roblox.com/docs/reference/engine/enums/RunContext)
//! (Legacy = 0, Server = 1, Client = 2, Plugin = 3).

use crate::config::Config;
use crate::scan::{CLIENT_DIRS, VENDOR_DIRS};
use rbx_dom_weak::types::Variant;
use rbx_dom_weak::{Instance, WeakDom, ustr};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// File extensions read as place or model files (case-insensitive).
pub const PLACE_EXTENSIONS: &[&str] = &["rbxl", "rbxm", "rbxlx", "rbxmx"];

/// Larger files are reported as not analysed without being decoded.
pub const MAX_PLACE_FILE_BYTES: u64 = 512 * 1024 * 1024;

/// Upper bound for the sum of the decompressed chunk sizes of a binary file.
pub const MAX_DECODED_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Deeper `<Item>` nesting in an XML file is reported as not analysed
/// (rbx_xml reads nested instances recursively).
pub const MAX_XML_DEPTH: usize = 2_000;

/// A script whose instance path (names plus one separator per level) is
/// longer than this makes the file "not analysed". Every finding repeats the
/// path, so without a bound a small file with a deep hierarchy could make the
/// report arbitrarily large.
pub const MAX_INSTANCE_PATH_BYTES: usize = 8 * 1024;

/// Upper bound for the instance paths of all scripts of one file together
/// (many scripts under one deep hierarchy).
pub const MAX_TOTAL_PATH_BYTES: usize = 8 * 1024 * 1024;

const BINARY_MAGIC: &[u8] = b"<roblox!";

/// Services whose descendants only run on the client (same list as the
/// Rojo classification in [`crate::rojo`]).
const CLIENT_SERVICES: &[&str] = &[
    "StarterPlayer",
    "StarterGui",
    "StarterPack",
    "ReplicatedFirst",
];
/// Services whose descendants are never replicated to clients.
const SERVER_SERVICES: &[&str] = &["ServerScriptService", "ServerStorage"];

/// True for `.rbxl`, `.rbxm`, `.rbxlx` and `.rbxmx` files.
pub fn is_place_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| PLACE_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// The nearest enclosing `Script` or `LocalScript` of a ModuleScript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    pub class_name: String,
    pub run_context: Option<u32>,
}

/// One script found in a place or model file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceScript {
    /// Instance names from the top-level instance (a service in a place) down
    /// to the script itself.
    pub names: Vec<String>,
    /// Class of the top-level instance, e.g. `ServerScriptService`.
    pub top_class: String,
    /// `Script`, `LocalScript` or `ModuleScript`.
    pub class_name: String,
    /// `RunContext` enum value of a `Script`, if the file stores one.
    pub run_context: Option<u32>,
    /// Nearest `Script` / `LocalScript` ancestor.
    pub owner: Option<Owner>,
    /// ModuleScript only: an ancestor below the top-level instance (a Tool,
    /// a Model, a folder in StarterCharacterScripts, ...) also contains a
    /// `Script` that runs on the server, which can `require` this module.
    #[serde(default)]
    pub beside_server_script: bool,
    pub source: String,
}

/// An instance name for display: control characters (newlines, escape
/// sequences, ...) are escaped so that a crafted name cannot forge report
/// lines.
pub fn display_name(name: &str) -> String {
    if !name.chars().any(char::is_control) {
        return name.to_string();
    }
    name.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

impl PlaceScript {
    /// `ServerScriptService.Shop.Handler`, like `Instance:GetFullName()`
    /// without the leading `game` (control characters escaped, see
    /// [`display_name`]).
    pub fn instance_path(&self) -> String {
        self.names
            .iter()
            .map(|n| display_name(n))
            .collect::<Vec<_>>()
            .join(".")
    }

    /// The script's own name (control characters escaped).
    pub fn script_name(&self) -> String {
        display_name(self.names.last().map(String::as_str).unwrap_or(""))
    }

    /// The path matched by `exclude` globs: names joined with `/`, with a
    /// `/` inside a name written as `%2F` so that it stays one component
    /// (`ServerScriptService/Tests%2FUnit/Spec`).
    pub fn exclude_path(&self) -> String {
        self.names
            .iter()
            .map(|n| n.replace('/', "%2F"))
            .collect::<Vec<_>>()
            .join("/")
    }
}

/// Where a script runs, as far as remotelint is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Server code: scanned.
    Server,
    /// Client (or Studio plugin) code: skipped unless `include_client`.
    Client,
    /// Inside a vendor folder (`Packages`, `_Index`, ...): always skipped.
    Vendor,
}

fn script_role(class_name: &str, run_context: Option<u32>) -> Role {
    match (class_name, run_context) {
        ("LocalScript", _) => Role::Client,
        // Client = 2, Plugin = 3. Legacy (0 / absent) and Server (1) only
        // ever run on the server.
        (_, Some(2) | Some(3)) => Role::Client,
        _ => Role::Server,
    }
}

/// Decide whether a script is server code (see the module docs).
pub fn classify(script: &PlaceScript, cfg: &Config) -> Role {
    let ancestors = &script.names[..script.names.len().saturating_sub(1)];
    if ancestors
        .iter()
        .any(|n| VENDOR_DIRS.contains(&n.to_ascii_lowercase().as_str()))
    {
        return Role::Vendor;
    }
    if script.class_name != "ModuleScript" {
        return script_role(&script.class_name, script.run_context);
    }
    if let Some(o) = &script.owner {
        return script_role(&o.class_name, o.run_context);
    }
    // A Tool in StarterPack or a folder in StarterCharacterScripts can hold
    // a server Script next to the ModuleScripts it requires; those modules
    // run on the server, whatever service they are stored in.
    if script.beside_server_script {
        return Role::Server;
    }
    if CLIENT_SERVICES.contains(&script.top_class.as_str()) {
        return Role::Client;
    }
    if SERVER_SERVICES.contains(&script.top_class.as_str()) {
        return Role::Server;
    }
    let client_named = ancestors.iter().any(|n| {
        CLIENT_DIRS.contains(&n.to_ascii_lowercase().as_str())
            || cfg.client_dirs.iter().any(|d| d.eq_ignore_ascii_case(n))
    });
    if client_named {
        Role::Client
    } else {
        Role::Server
    }
}

fn source_of(inst: &Instance) -> String {
    match inst.properties.get(&ustr("Source")) {
        Some(Variant::String(s)) => s.clone(),
        Some(Variant::BinaryString(b)) => String::from_utf8_lossy(b.as_ref()).into_owned(),
        Some(Variant::SharedString(s)) => String::from_utf8_lossy(s.data()).into_owned(),
        _ => String::new(),
    }
}

fn run_context_of(inst: &Instance) -> Option<u32> {
    match inst.properties.get(&ustr("RunContext")) {
        Some(Variant::Enum(e)) => Some(e.to_u32()),
        _ => None,
    }
}

fn is_script_class(class: &str) -> bool {
    matches!(class, "Script" | "LocalScript" | "ModuleScript")
}

/// The ancestors of a script below the top-level instance.
fn middle<'a, 'b>(chain: &'b [&'a Instance]) -> &'b [&'a Instance] {
    if chain.len() > 2 {
        &chain[1..chain.len() - 1]
    } else {
        &[]
    }
}

/// A `Script` whose RunContext lets it run on the server (Legacy, Server).
fn is_server_script(inst: &Instance) -> bool {
    inst.class.as_str() == "Script" && script_role("Script", run_context_of(inst)) == Role::Server
}

/// All scripts of a decoded DOM, sorted by instance path (sibling order is
/// not meaningful in Roblox, and sorting keeps reports stable). Fails when
/// an instance path is longer than [`MAX_INSTANCE_PATH_BYTES`] or all paths
/// together exceed [`MAX_TOTAL_PATH_BYTES`].
pub fn scripts_of(dom: &WeakDom) -> Result<Vec<PlaceScript>, String> {
    let root = dom.root_ref();
    let mut chains: Vec<Vec<&Instance>> = Vec::new();
    let mut total = 0usize;
    for inst in dom.descendants() {
        if !is_script_class(inst.class.as_str()) {
            continue;
        }
        // Walk up to the root (iteratively; hierarchies can be deep), and
        // stop as soon as the path gets too long.
        let mut chain: Vec<&Instance> = vec![inst];
        let mut bytes = inst.name.len() + 1;
        let mut cur = inst.parent();
        loop {
            if bytes > MAX_INSTANCE_PATH_BYTES {
                return Err(format!(
                    "the instance path of a script is longer than {} KiB (hierarchy too deep or names too long)",
                    MAX_INSTANCE_PATH_BYTES / 1024
                ));
            }
            if cur == root {
                break;
            }
            let Some(p) = dom.get_by_ref(cur) else { break };
            bytes += p.name.len() + 1;
            chain.push(p);
            cur = p.parent();
        }
        total += bytes;
        if total > MAX_TOTAL_PATH_BYTES {
            return Err(format!(
                "the instance paths of all scripts together are longer than {} MiB",
                MAX_TOTAL_PATH_BYTES / (1024 * 1024)
            ));
        }
        chain.reverse();
        chains.push(chain);
    }
    // Containers below the top-level instance that hold a server Script.
    let mut server_containers = std::collections::HashSet::new();
    for chain in &chains {
        if is_server_script(chain[chain.len() - 1]) {
            for a in middle(chain) {
                server_containers.insert(a.referent());
            }
        }
    }
    let mut out = Vec::with_capacity(chains.len());
    for chain in chains {
        let inst = chain[chain.len() - 1];
        let class = inst.class.as_str();
        let owner = chain[..chain.len() - 1]
            .iter()
            .rev()
            .find(|a| matches!(a.class.as_str(), "Script" | "LocalScript"))
            .map(|a| Owner {
                class_name: a.class.to_string(),
                run_context: run_context_of(a),
            });
        let beside_server_script = class == "ModuleScript"
            && owner.is_none()
            && middle(&chain)
                .iter()
                .any(|a| server_containers.contains(&a.referent()));
        out.push(PlaceScript {
            names: chain.iter().map(|i| i.name.clone()).collect(),
            top_class: chain[0].class.to_string(),
            class_name: class.to_string(),
            run_context: if class == "Script" {
                run_context_of(inst)
            } else {
                None
            },
            owner,
            beside_server_script,
            source: source_of(inst),
        });
    }
    out.sort_by(|a, b| a.names.cmp(&b.names));
    Ok(out)
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Cheap sanity checks on a binary file before rbx_binary allocates buffers
/// sized by its header and chunk headers. Layout (rbx-dom
/// [binary format spec](https://dom.rojo.space/binary.html), mirrored by
/// `rbx_binary::deserializer::header` and `rbx_binary::chunk`): a 32-byte
/// file header (magic, signature, u16 version, u32 type count, u32 instance
/// count, 8 reserved bytes), then chunks with a 16-byte header (4-byte name,
/// u32 compressed length, u32 decompressed length, u32 reserved).
fn precheck_binary(bytes: &[u8]) -> Result<(), String> {
    let (Some(num_types), Some(num_instances)) = (read_u32(bytes, 16), read_u32(bytes, 20)) else {
        return Err("truncated binary header".into());
    };
    let mut at = 32usize;
    let mut decoded: u64 = 0;
    while at + 16 <= bytes.len() {
        let name = &bytes[at..at + 4];
        let compressed = read_u32(bytes, at + 4).unwrap_or(0) as u64;
        let len = read_u32(bytes, at + 8).unwrap_or(0) as u64;
        let stored = if compressed == 0 { len } else { compressed };
        let remaining = (bytes.len() - at - 16) as u64;
        if stored > remaining {
            return Err(format!(
                "chunk {} claims {stored} bytes but only {remaining} remain (truncated or corrupt file)",
                name.escape_ascii()
            ));
        }
        decoded += len;
        if decoded > MAX_DECODED_BYTES {
            return Err(format!(
                "decompressed size exceeds {} MiB",
                MAX_DECODED_BYTES / (1024 * 1024)
            ));
        }
        at += 16 + stored as usize;
        if name == b"END\0" {
            break;
        }
    }
    // Every instance has a 4-byte referent in an INST chunk and every type
    // its own INST chunk, so larger counts are corrupt.
    if u64::from(num_instances) * 4 > decoded + 4 || u64::from(num_types) * 4 > decoded + 4 {
        return Err(format!(
            "header claims {num_types} classes and {num_instances} instances, more than the file holds"
        ));
    }
    Ok(())
}

/// Index just past the first `pat` at or after `from`.
fn find_after(bytes: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(pat.len())
        .position(|w| w == pat)
        .map(|p| from + p + pat.len())
}

/// Index just past the `>` that ends the tag starting before `from`
/// (`>` inside quoted attribute values does not end it).
fn tag_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut quote = None;
    for (k, &c) in bytes.iter().enumerate().skip(from) {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(c),
            (None, b'>') => return Some(k + 1),
            _ => {}
        }
    }
    None
}

/// True if the tag name at the start of `rest` is `Item`, with or without a
/// namespace prefix (rbx_xml compares `local_name`).
fn is_item_tag(rest: &[u8]) -> bool {
    let len = rest
        .iter()
        .position(|c| c.is_ascii_whitespace() || matches!(c, b'>' | b'/'))
        .unwrap_or(rest.len());
    let name = &rest[..len];
    let local = name.rsplit(|&c| c == b':').next().unwrap_or(name);
    local == b"Item"
}

/// Maximum `<Item>` nesting depth of an XML file. A small tokenizer: comments,
/// CDATA sections, processing instructions and declarations are skipped,
/// self-closing `<Item/>` does not nest, and end tags may contain whitespace
/// (`</Item >`).
fn xml_item_depth(bytes: &[u8]) -> usize {
    let (mut depth, mut max, mut i) = (0usize, 0usize, 0usize);
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &bytes[i..];
        let next = if rest.starts_with(b"<!--") {
            find_after(bytes, i + 4, b"-->")
        } else if rest.starts_with(b"<![CDATA[") {
            find_after(bytes, i + 9, b"]]>")
        } else if rest.starts_with(b"<?") {
            find_after(bytes, i + 2, b"?>")
        } else if rest.starts_with(b"<!") {
            tag_end(bytes, i + 2)
        } else if rest.starts_with(b"</") {
            if is_item_tag(&rest[2..]) {
                depth = depth.saturating_sub(1);
            }
            tag_end(bytes, i + 2)
        } else {
            let end = tag_end(bytes, i + 1);
            if let Some(e) = end
                && is_item_tag(&rest[1..])
                && bytes[e - 2] != b'/'
            {
                depth += 1;
                max = max.max(depth);
            }
            end
        };
        match next {
            Some(n) => i = n,
            None => break,
        }
    }
    max
}

fn decode_dom(bytes: &[u8]) -> Result<WeakDom, String> {
    if bytes.starts_with(BINARY_MAGIC) {
        precheck_binary(bytes)?;
        rbx_binary::from_reader(bytes).map_err(|e| format!("invalid binary place/model file: {e}"))
    } else {
        let start = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let start = &start[start.iter().take_while(|b| b.is_ascii_whitespace()).count()..];
        if !(start.starts_with(b"<roblox") || start.starts_with(b"<?xml")) {
            return Err(
                "not a Roblox place or model file (no binary `<roblox!` or XML `<roblox` header)"
                    .into(),
            );
        }
        let depth = xml_item_depth(bytes);
        if depth > MAX_XML_DEPTH {
            return Err(format!(
                "instances nested {depth} levels deep (limit {MAX_XML_DEPTH})"
            ));
        }
        rbx_xml::from_reader_default(bytes)
            .map_err(|e| format!("invalid XML place/model file: {e}"))
    }
}

/// Decode a place or model file (binary or XML, detected from the content)
/// and return its scripts. Never panics: decoder panics are returned as
/// errors. A crafted file can still make the decoder request a very large
/// allocation, which aborts the process; the CLI therefore decodes each file
/// in a child process (see `--internal-decode-place` in `src/main.rs`).
pub fn extract_scripts(bytes: &[u8]) -> Result<Vec<PlaceScript>, String> {
    if bytes.len() as u64 > MAX_PLACE_FILE_BYTES {
        return Err(format!(
            "file is larger than {} MiB",
            MAX_PLACE_FILE_BYTES / (1024 * 1024)
        ));
    }
    let joined = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name(crate::analyze::ANALYSIS_THREAD_NAME.to_string())
            .stack_size(64 * 1024 * 1024)
            .spawn_scoped(scope, || decode_dom(bytes).and_then(|dom| scripts_of(&dom)))
            .map(|h| h.join())
    });
    match joined {
        Ok(Ok(result)) => result,
        Ok(Err(payload)) => Err(format!(
            "internal error in the place file decoder: {}",
            crate::analyze::panic_text(payload.as_ref())
        )),
        Err(_) => decode_dom(bytes).and_then(|dom| scripts_of(&dom)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(names: &[&str], top: &str, class: &str, rc: Option<u32>) -> PlaceScript {
        PlaceScript {
            names: names.iter().map(|n| n.to_string()).collect(),
            top_class: top.into(),
            class_name: class.into(),
            run_context: rc,
            owner: None,
            beside_server_script: false,
            source: String::new(),
        }
    }

    #[test]
    fn roles() {
        let cfg = Config::default();
        let sss = "ServerScriptService";
        assert_eq!(
            classify(&s(&[sss, "A"], sss, "Script", None), &cfg),
            Role::Server
        );
        assert_eq!(
            classify(&s(&[sss, "A"], sss, "Script", Some(2)), &cfg),
            Role::Client
        );
        assert_eq!(
            classify(&s(&[sss, "A"], sss, "Script", Some(3)), &cfg),
            Role::Client
        );
        assert_eq!(
            classify(&s(&[sss, "A"], sss, "LocalScript", None), &cfg),
            Role::Client
        );
        let rs = "ReplicatedStorage";
        assert_eq!(
            classify(&s(&[rs, "M"], rs, "ModuleScript", None), &cfg),
            Role::Server
        );
        assert_eq!(
            classify(&s(&[rs, "Client", "M"], rs, "ModuleScript", None), &cfg),
            Role::Client
        );
        assert_eq!(
            classify(&s(&[rs, "Packages", "M"], rs, "ModuleScript", None), &cfg),
            Role::Vendor
        );
        let sg = "StarterGui";
        assert_eq!(
            classify(&s(&[sg, "M"], sg, "ModuleScript", None), &cfg),
            Role::Client
        );
        assert_eq!(
            classify(&s(&[sg, "S"], sg, "Script", Some(0)), &cfg),
            Role::Server
        );
        let mut owned = s(&["Workspace", "L", "M"], "Workspace", "ModuleScript", None);
        owned.owner = Some(Owner {
            class_name: "LocalScript".into(),
            run_context: None,
        });
        assert_eq!(classify(&owned, &cfg), Role::Client);
    }

    #[test]
    fn xml_depth_ignores_cdata() {
        let x = b"<roblox><Item class=\"A\"><![CDATA[<Item <Item <Item]]><Item class=\"B\"></Item></Item></roblox>";
        assert_eq!(xml_item_depth(x), 2);
        assert_eq!(xml_item_depth(b"<Items><Item>"), 1);
    }

    #[test]
    fn xml_depth_tokenizer() {
        // Comments, processing instructions and declarations are skipped.
        let x = b"<!DOCTYPE r><Item><!--</Item>--><?p </Item>?><Item a=\"x>y\"></Item ></Item>";
        assert_eq!(xml_item_depth(x), 2);
        // Self-closing items do not nest; a namespace prefix still counts.
        assert_eq!(xml_item_depth(b"<Item/><Item /><Item c='/'/>"), 0);
        assert_eq!(xml_item_depth(b"<r:Item><r:Item></r:Item ></r:Item>"), 2);
        assert_eq!(xml_item_depth(b"<Item><!-- unterminated <Item>"), 1);
    }

    #[test]
    fn display_names_escape_control_characters() {
        assert_eq!(display_name("A.B"), "A.B");
        assert_eq!(display_name("a\nb\u{1b}"), "a\\nb\\u{1b}");
        let mut x = s(&["S", "Tests/Unit", "a\nb"], "S", "Script", None);
        assert_eq!(x.instance_path(), "S.Tests/Unit.a\\nb");
        assert_eq!(x.exclude_path(), "S/Tests%2FUnit/a\nb");
        x.names.pop();
        assert_eq!(x.script_name(), "Tests/Unit");
    }

    #[test]
    fn binary_precheck_rejects_huge_counts() {
        let mut b = Vec::new();
        b.extend_from_slice(b"<roblox!\x89\xff\x0d\x0a\x1a\x0a\0\0");
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&u32::MAX.to_le_bytes());
        b.extend_from_slice(&[0; 8]);
        b.extend_from_slice(b"END\0");
        b.extend_from_slice(&[0; 12]);
        assert!(precheck_binary(&b).is_err());
        assert!(extract_scripts(&b).is_err());
        assert!(extract_scripts(b"<roblox!").is_err());
        assert!(extract_scripts(b"not xml at all <<<").is_err());
    }
}
