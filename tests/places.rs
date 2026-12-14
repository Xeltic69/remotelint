//! Place and model files. Golden vectors: every
//! `tests/vectors/places/<name>.rbxlx` / `.rbxmx` (hand-written XML) is
//! linted as is and after conversion to the binary format with rbx_binary
//! (`.rbxl` / `.rbxm`); both must give `<name>.expected.json`. Set
//! `REMOTELINT_BLESS=1` to rewrite expectations.

use remotelint::place::{Role, classify, extract_scripts};
use remotelint::{Config, lint_paths, output};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn tmp_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Convert an XML place/model file to the binary format.
fn to_binary(xml: &Path) -> Vec<u8> {
    let dom = rbx_xml::from_reader_default(std::fs::File::open(xml).unwrap()).unwrap();
    let mut out = Vec::new();
    rbx_binary::to_writer(&mut out, &dom, dom.root().children()).unwrap();
    out
}

fn actual_for(file: &Path) -> Value {
    let cfg = Config::default();
    let bytes = std::fs::read(file).unwrap();
    let scripts: Vec<Value> = extract_scripts(&bytes)
        .unwrap()
        .iter()
        .map(|s| {
            let role = match classify(s, &cfg) {
                Role::Server => "server",
                Role::Client => "client",
                Role::Vendor => "vendor",
            };
            json!({ "instance": s.instance_path(), "class": s.class_name, "role": role })
        })
        .collect();
    let report = lint_paths(&[file.to_path_buf()], &cfg);
    let findings: Vec<Value> = report
        .findings
        .iter()
        .map(|f| {
            json!({
                "instance": f.instance,
                "rule": f.rule_id,
                "line": f.line,
                "column": f.column,
                "level": f.level.as_str(),
                "param": f.param,
            })
        })
        .collect();
    let failures: Vec<Value> = report
        .parse_failures
        .iter()
        .map(|p| json!({ "instance": p.instance }))
        .collect();
    json!({
        "scripts": scripts,
        "files_scanned": report.files_scanned,
        "files_skipped_client": report.files_skipped_client,
        "handlers": report.handlers,
        "unresolved_handlers": report.unresolved_handlers,
        "findings": findings,
        "parse_failures": failures,
    })
}

#[test]
fn golden_place_vectors() {
    let dir = root().join("tests/vectors/places");
    let bin_dir = tmp_dir("golden-places");
    let bless = std::env::var_os("REMOTELINT_BLESS").is_some();
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "rbxlx" || e == "rbxmx"))
        .collect();
    entries.sort();
    assert!(entries.len() >= 2);
    for xml in entries {
        let expected_path = xml.with_extension("expected.json");
        let actual = actual_for(&xml);
        if bless {
            std::fs::write(
                &expected_path,
                serde_json::to_string_pretty(&actual).unwrap() + "\n",
            )
            .unwrap();
        }
        let expected: Value =
            serde_json::from_str(&std::fs::read_to_string(&expected_path).unwrap()).unwrap();
        assert_eq!(actual, expected, "vector {}", xml.display());
        // The same DOM in the binary format gives the same result.
        let ext = if xml.extension().unwrap() == "rbxlx" {
            "rbxl"
        } else {
            "rbxm"
        };
        let bin = bin_dir.join(xml.with_extension(ext).file_name().unwrap());
        std::fs::write(&bin, to_binary(&xml)).unwrap();
        assert!(std::fs::read(&bin).unwrap().starts_with(b"<roblox!"));
        assert_eq!(
            actual_for(&bin),
            expected,
            "binary vector {}",
            bin.display()
        );
    }
}

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_remotelint"))
}

fn place_fixture() -> PathBuf {
    root().join("tests/vectors/places/place_runcontext.rbxlx")
}

#[test]
fn cli_text_json_sarif() {
    let out = bin().arg(place_fixture()).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains(
            "place_runcontext.rbxlx:ServerScriptService.Shop.Handler:4:36: warning[RL002/"
        ),
        "{text}"
    );
    assert!(text.contains("place_runcontext.rbxlx:ServerScriptService.Broken: parse error:"));
    assert!(text.contains("Place/model files: 1 decoded"));

    let out = bin()
        .arg(place_fixture())
        .args(["-f", "json"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stats"]["place_files"], 1);
    let f = v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["rule_id"] == "RL002")
        .unwrap();
    assert_eq!(f["path"], "place_runcontext.rbxlx");
    assert_eq!(f["instance"], "ServerScriptService.Shop.Handler");
    assert_eq!(
        v["parse_failures"][0]["instance"],
        "ServerScriptService.Broken"
    );

    let out = bin()
        .arg(place_fixture())
        .args(["-f", "sarif"])
        .output()
        .unwrap();
    let sarif: Value = serde_json::from_slice(&out.stdout).unwrap();
    let schema: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("tests/data/sarif-schema-2.1.0.json")).unwrap(),
    )
    .unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&sarif)
        .map(|e| e.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let result = sarif["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["ruleId"] == "RL002")
        .unwrap();
    let loc = &result["locations"][0];
    assert_eq!(loc["physicalLocation"]["region"]["startLine"], 4);
    assert_eq!(
        loc["physicalLocation"]["artifactLocation"]["uri"],
        "place_runcontext.rbxlx"
    );
    assert_eq!(
        loc["logicalLocations"][0]["fullyQualifiedName"],
        "ServerScriptService.Shop.Handler"
    );
    assert_eq!(loc["logicalLocations"][0]["name"], "Handler");
}

#[test]
fn json_and_sarif_from_library() {
    let report = lint_paths(&[place_fixture()], &Config::default());
    let sarif = output::to_sarif(&report);
    let n = report.findings.len();
    assert_eq!(sarif["runs"][0]["results"].as_array().unwrap().len(), n);
}

#[test]
fn directories_with_place_files() {
    let dir = tmp_dir("place-dir");
    std::fs::copy(place_fixture(), dir.join("Game.rbxlx")).unwrap();
    std::fs::write(dir.join("Game.rbxl"), to_binary(&place_fixture())).unwrap();
    std::fs::write(dir.join("x.server.luau"), "print(1)\n").unwrap();
    let report = lint_paths(std::slice::from_ref(&dir), &Config::default());
    assert_eq!(report.place_files, 2);
    assert!(report.findings.iter().any(|f| f.path == "Game.rbxl"));
    assert!(report.findings.iter().any(|f| f.path == "Game.rbxlx"));

    // With a Rojo project, place files in the folder are build outputs of
    // the same sources: skipped and counted. Naming one scans it.
    std::fs::write(
        dir.join("default.project.json"),
        r#"{ "name": "g", "tree": { "$className": "DataModel" } }"#,
    )
    .unwrap();
    let report = lint_paths(std::slice::from_ref(&dir), &Config::default());
    assert_eq!((report.place_files, report.place_files_skipped), (0, 2));
    assert!(report.rojo_projects.len() == 1);
    let report = lint_paths(&[dir.join("Game.rbxl")], &Config::default());
    assert_eq!(report.place_files, 1);
    assert!(report.rojo_projects.is_empty());

    // `exclude` globs match the place file and instance paths.
    let cfg = Config::from_toml_str("exclude = [\"ServerScriptService/**\"]").unwrap();
    let report = lint_paths(&[place_fixture()], &cfg);
    assert!(report.findings.iter().all(|f| {
        !f.instance
            .as_deref()
            .unwrap()
            .starts_with("ServerScriptService.")
    }));
    assert!(report.parse_failures.is_empty());
}

#[test]
fn include_client_scans_client_scripts() {
    let cfg = Config {
        include_client: true,
        ..Config::default()
    };
    let report = lint_paths(&[place_fixture()], &cfg);
    assert_eq!(report.files_skipped_client, 0);
    let instances: Vec<&str> = report
        .findings
        .iter()
        .filter_map(|f| f.instance.as_deref())
        .collect();
    assert!(instances.contains(&"StarterPlayer.StarterPlayerScripts.Main"));
    // Vendor folders stay skipped.
    assert!(!instances.iter().any(|i| i.contains("Packages")));
}

/// Corrupt, truncated, crafted and deeply nested files are reported as not
/// analysed; the scan never crashes and the exit code is 1.
#[test]
fn hostile_place_files() {
    let dir = tmp_dir("hostile-places");
    let good = to_binary(&place_fixture());
    std::fs::write(dir.join("truncated.rbxl"), &good[..good.len() / 2]).unwrap();
    std::fs::write(dir.join("garbage.rbxl"), b"\x00\x01binary junk").unwrap();
    std::fs::write(dir.join("empty.rbxm"), b"").unwrap();
    std::fs::write(dir.join("bad.rbxlx"), b"<roblox version=\"4\"><Item class=").unwrap();
    // A META chunk whose entry count asks rbx_binary for a huge HashMap
    // (`metadata.reserve(len)`): an allocation failure aborts the decoder
    // process, not the scan.
    let mut meta = Vec::new();
    meta.extend_from_slice(b"<roblox!\x89\xff\x0d\x0a\x1a\x0a\0\0");
    meta.extend_from_slice(&0u32.to_le_bytes());
    meta.extend_from_slice(&0u32.to_le_bytes());
    meta.extend_from_slice(&[0; 8]);
    meta.extend_from_slice(b"META");
    meta.extend_from_slice(&0u32.to_le_bytes());
    meta.extend_from_slice(&4u32.to_le_bytes());
    meta.extend_from_slice(&0u32.to_le_bytes());
    meta.extend_from_slice(&u32::MAX.to_le_bytes());
    std::fs::write(dir.join("meta.rbxl"), &meta).unwrap();
    // 100,000 nested <Item>s would overflow rbx_xml's recursive reader.
    let mut deep = String::from("<roblox version=\"4\">");
    deep.push_str(&"<Item class=\"Folder\" referent=\"R\">".repeat(100_000));
    std::fs::write(dir.join("deep.rbxmx"), deep).unwrap();
    // Random byte mutations of a valid binary place.
    let mut seed: u64 = 0x5eed_1234_abcd_ef01;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for i in 0..40 {
        let mut b = good.clone();
        for _ in 0..1 + next() % 8 {
            let at = (next() as usize) % b.len();
            b[at] = next() as u8;
        }
        std::fs::write(dir.join(format!("mut{i:02}.rbxl")), &b).unwrap();
    }
    let out = bin().arg(&dir).args(["-f", "json"]).output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let failed: Vec<&str> = v["parse_failures"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["instance"].is_null())
        .map(|p| p["path"].as_str().unwrap())
        .collect();
    for name in [
        "truncated.rbxl",
        "garbage.rbxl",
        "empty.rbxm",
        "bad.rbxlx",
        "meta.rbxl",
        "deep.rbxmx",
    ] {
        assert!(failed.contains(&name), "{name} not reported: {failed:?}");
    }
}

/// A deep but reasonable hierarchy (up to the XML limit) decodes in both
/// formats. The rbx_xml/rbx_binary calls of the test itself need a big stack.
#[test]
fn deep_hierarchy_decodes() {
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(deep_hierarchy)
        .unwrap()
        .join()
        .unwrap();
}

fn deep_hierarchy() {
    let depth = remotelint::place::MAX_XML_DEPTH - 1;
    let mut x = String::from("<roblox version=\"4\">");
    for i in 0..depth {
        x.push_str(&format!(
            "<Item class=\"Folder\" referent=\"R{i}\"><Properties><string name=\"Name\">F</string></Properties>"
        ));
    }
    x.push_str("<Item class=\"Script\" referent=\"S\"><Properties><string name=\"Name\">S</string><ProtectedString name=\"Source\">workspace.R:InvokeClient(p)</ProtectedString></Properties></Item>");
    x.push_str(&"</Item>".repeat(depth));
    x.push_str("</roblox>");
    let scripts = extract_scripts(x.as_bytes()).unwrap();
    assert_eq!(scripts.len(), 1);
    assert_eq!(scripts[0].names.len(), depth + 1);
    let dom = rbx_xml::from_str_default(&x).unwrap();
    let mut b = Vec::new();
    rbx_binary::to_writer(&mut b, &dom, dom.root().children()).unwrap();
    assert_eq!(extract_scripts(&b).unwrap(), scripts);
}

/// Wrap `body` (XML `<Item>`s) into a place file.
fn xml_place(body: &str) -> String {
    format!("<roblox version=\"4\">{body}</roblox>")
}

/// One XML `<Item>` with a name and, for scripts, a Source.
fn xml_item(class: &str, name: &str, source: Option<&str>, children: &str) -> String {
    let src = source
        .map(|s| format!("<ProtectedString name=\"Source\"><![CDATA[{s}]]></ProtectedString>"))
        .unwrap_or_default();
    format!(
        "<Item class=\"{class}\"><Properties><string name=\"Name\">{name}</string>{src}</Properties>{children}</Item>"
    )
}

/// Run `f` on a thread with a big stack (rbx_xml / rbx_binary in the test
/// itself recurse per nesting level).
fn big_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

/// Regression: a few KB of binary model with a deep hierarchy and many
/// scripts made the decoder print hundreds of MB (every script repeats its
/// instance path). Long paths are now "not analysed".
#[test]
fn instance_path_amplification_is_bounded() {
    big_stack(|| {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};
        let dir = tmp_dir("amplification");
        // (depth, scripts): one path over 8 KiB, then many 7 KB paths.
        for (name, depth, scripts) in [("deep.rbxm", 2_000, 5), ("many.rbxm", 1_000, 1_300)] {
            let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
            let mut parent = dom.insert(
                dom.root_ref(),
                InstanceBuilder::new("ServerScriptService").with_name("ServerScriptService"),
            );
            for _ in 0..depth {
                parent = dom.insert(parent, InstanceBuilder::new("Folder").with_name("Folder"));
            }
            for i in 0..scripts {
                dom.insert(
                    parent,
                    InstanceBuilder::new("Script")
                        .with_name(format!("S{i}"))
                        .with_property("Source", "print(1)"),
                );
            }
            let mut bytes = Vec::new();
            rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
            assert!(bytes.len() < 64 * 1024, "{name}: {} bytes", bytes.len());
            let err = extract_scripts(&bytes).unwrap_err();
            assert!(err.contains("instance path"), "{name}: {err}");
            let file = dir.join(name);
            std::fs::write(&file, &bytes).unwrap();
            let out = bin().arg(&file).args(["-f", "json"]).output().unwrap();
            assert_eq!(out.status.code(), Some(1));
            assert!(
                out.stdout.len() < 16 * 1024,
                "{name}: {} bytes",
                out.stdout.len()
            );
            let v: Value = serde_json::from_slice(&out.stdout).unwrap();
            let msg = v["parse_failures"][0]["message"].as_str().unwrap();
            assert!(msg.contains("instance path"), "{msg}");
        }
    });
}

/// Regression: a ModuleScript next to a server Script in a StarterPack Tool
/// or in StarterCharacterScripts was skipped as client code (also covered
/// by the golden vector `starter_tool_modules.rbxlx`).
#[test]
fn modules_beside_server_scripts_in_starter_services() {
    let file = root().join("tests/vectors/places/starter_tool_modules.rbxlx");
    let report = lint_paths(&[file], &Config::default());
    let instances: Vec<&str> = report
        .findings
        .iter()
        .filter_map(|f| f.instance.as_deref())
        .collect();
    assert!(
        instances.contains(&"StarterPack.Sword.Handler"),
        "{instances:?}"
    );
    assert!(
        instances.contains(&"StarterPlayer.StarterCharacterScripts.Regen"),
        "{instances:?}"
    );
    // Next to a LocalScript or alone in StarterPlayerScripts: client.
    assert!(
        !instances
            .iter()
            .any(|i| i.ends_with("Util") || i.ends_with("ClientModule"))
    );
    assert_eq!(report.files_skipped_client, 3);
}

/// Regression: `</Item>` inside an XML comment fooled the depth guard (and
/// 200,000 such levels overflowed the stack), while `</Item >` was never
/// counted as an end tag.
#[test]
fn xml_depth_guard_handles_comments_and_end_tag_whitespace() {
    let mut x = String::from("<roblox version=\"4\">");
    for i in 0..3_000 {
        x.push_str(&format!(
            "<Item class=\"Folder\" referent=\"R{i}\"><!--</Item>--><?pi </Item>?>"
        ));
    }
    let err = extract_scripts(x.as_bytes()).unwrap_err();
    assert!(err.contains("nested 3000 levels"), "{err}");

    let mut flat = String::from("<roblox version=\"4\">");
    for i in 0..2_500 {
        flat.push_str(&format!(
            "<Item class=\"Folder\" referent=\"R{i}\"><Properties><string name=\"Name\">F</string></Properties></Item >"
        ));
    }
    flat.push_str("</roblox>");
    assert_eq!(extract_scripts(flat.as_bytes()).unwrap(), vec![]);
}

/// Regression: a place file whose name starts with `-` was passed to the
/// decoder process as a separate argument and read as a flag.
#[test]
fn place_file_name_starting_with_dash() {
    let dir = tmp_dir("dash-name");
    std::fs::copy(place_fixture(), dir.join("-evil.rbxlx")).unwrap();
    let out = bin()
        .current_dir(&dir)
        .args(["-f", "json", "--", "-evil.rbxlx"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stats"]["place_files"], 1, "{v}");
    assert!(
        v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "-evil.rbxlx")
    );
}

/// Regression: a decoder panic put the raw panic-hook output (thread id,
/// build-machine source path, backtrace note) into the report.
#[test]
fn decoder_panic_message_is_clean() {
    // rbx_binary 3.0.1 `chunk.rs` `decode_chunk_header` panics when a chunk's
    // reserved field is not zero.
    let mut b = Vec::new();
    b.extend_from_slice(b"<roblox!\x89\xff\x0d\x0a\x1a\x0a\0\0");
    b.extend_from_slice(&[0; 16]);
    b.extend_from_slice(b"META");
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(b"END\0");
    b.extend_from_slice(&[0; 12]);
    let dir = tmp_dir("panic-message");
    std::fs::write(dir.join("p.rbxl"), &b).unwrap();
    let out = bin()
        .arg(dir.join("p.rbxl"))
        .args(["-f", "json"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        v["parse_failures"][0]["message"],
        "place/model file not analysed: internal error in the place file decoder: \
         Chunk reserved space was not zero, it was 1. This chunk may be malformed."
    );
}

/// The decoder process is killed after `REMOTELINT_DECODE_TIMEOUT` seconds.
#[test]
fn decoder_timeout() {
    let out = bin()
        .arg(place_fixture())
        .args(["-f", "json"])
        .env("REMOTELINT_DECODE_TIMEOUT", "0")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let msg = v["parse_failures"][0]["message"].as_str().unwrap();
    assert!(msg.contains("did not finish within 0 s"), "{msg}");
}

fn names_place() -> String {
    let invoke = Some("workspace.R:InvokeClient(p)\n");
    xml_place(&xml_item(
        "ServerScriptService",
        "ServerScriptService",
        None,
        &[
            xml_item(
                "Folder",
                "Tests/Unit",
                None,
                &xml_item("Script", "Spec", invoke, ""),
            ),
            xml_item(
                "Script",
                "H&#10;fake.lua:1:1: error[RL999/x] spoofed",
                invoke,
                "",
            ),
            xml_item("Script", "A.B", invoke, ""),
        ]
        .concat(),
    ))
}

/// Regression: instance names with a newline forged report lines, SARIF
/// `logicalLocations.name` cut names at `.`, and `exclude` globs split names
/// containing `/`.
#[test]
fn instance_names_are_sanitised() {
    let dir = tmp_dir("names");
    let file = dir.join("names.rbxlx");
    std::fs::write(&file, names_place()).unwrap();
    let out = bin().arg(&file).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.lines().any(|l| l.starts_with("fake.lua")), "{text}");
    assert!(
        text.contains("ServerScriptService.H\\nfake.lua:1:1"),
        "{text}"
    );

    let report = lint_paths(std::slice::from_ref(&file), &Config::default());
    let sarif = output::to_sarif(&report);
    let names: Vec<&str> = sarif["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            r["locations"][0]["logicalLocations"][0]["name"]
                .as_str()
                .unwrap()
        })
        .collect();
    assert!(names.contains(&"A.B"), "{names:?}");
    assert!(
        names.contains(&"H\\nfake.lua:1:1: error[RL999/x] spoofed"),
        "{names:?}"
    );

    let cfg = Config::from_toml_str("exclude = [\"ServerScriptService/Tests/**\"]").unwrap();
    let report = lint_paths(std::slice::from_ref(&file), &cfg);
    assert_eq!(report.files_scanned, 3);
    let cfg = Config::from_toml_str("exclude = [\"ServerScriptService/Tests%2FUnit/**\"]").unwrap();
    let report = lint_paths(std::slice::from_ref(&file), &cfg);
    assert_eq!(report.files_scanned, 2);
}

/// Regression: GitHub code scanning identifies alerts by ruleId and
/// `primaryLocationLineHash` only (docs.github.com "SARIF support for code
/// scanning"), and github/codeql-action `src/fingerprints.ts` computes that
/// hash from the place file's bytes at `startLine`. Findings of one rule at
/// the same line of two scripts must still get different fingerprints.
#[test]
fn sarif_fingerprints_distinguish_scripts() {
    let invoke = Some("workspace.R:InvokeClient(p)\nworkspace.R:InvokeClient(q)\n");
    let place = xml_place(&xml_item(
        "ServerScriptService",
        "ServerScriptService",
        None,
        &[
            xml_item("Script", "One", invoke, ""),
            xml_item("Script", "Two", invoke, ""),
        ]
        .concat(),
    ));
    let dir = tmp_dir("fingerprints");
    let file = dir.join("fp.rbxlx");
    std::fs::write(&file, place).unwrap();
    let report = lint_paths(std::slice::from_ref(&file), &Config::default());
    let sarif = output::to_sarif(&report);
    let results = sarif["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 4);
    let mut fps: Vec<&str> = results
        .iter()
        .map(|r| {
            r["partialFingerprints"]["primaryLocationLineHash"]
                .as_str()
                .unwrap()
        })
        .collect();
    fps.sort();
    fps.dedup();
    assert_eq!(fps.len(), 4, "{fps:?}");
    // Stable across runs.
    let again = output::to_sarif(&lint_paths(&[file], &Config::default()));
    assert_eq!(again["runs"][0]["results"], sarif["runs"][0]["results"]);
}

/// `require(script.Parent.Wallet)` inside a place file: the module is the
/// ModuleScript of the same place, and its function is followed. The finding
/// stays in the script that holds the handler.
#[test]
fn modules_of_a_place_are_followed() {
    let main = xml_item(
        "Script",
        "Main",
        Some(
            "local Wallet = require(script.Parent.Wallet)\n\
             game.ReplicatedStorage.Remotes.Pay.OnServerEvent:Connect(function(player, cost)\n\
             \tif Cooldown.active(player) then return end\n\
             \tif typeof(cost) ~= \"number\" or cost ~= cost then return end\n\
             \tWallet.charge(player, cost)\n\
             end)\n",
        ),
        "",
    );
    let wallet = xml_item(
        "ModuleScript",
        "Wallet",
        Some(
            "local Wallet = {}\n\
             function Wallet.charge(player, cost)\n\
             \tplayer.leaderstats.Coins.Value -= cost\n\
             end\n\
             return Wallet\n",
        ),
        "",
    );
    let place = xml_place(&xml_item(
        "ServerScriptService",
        "ServerScriptService",
        None,
        &format!("{main}{wallet}"),
    ));
    let dir = tmp_dir("place_modules");
    let file = dir.join("Game.rbxlx");
    std::fs::write(&file, place).unwrap();
    let report = lint_paths(&[file], &Config::default());
    let hits: Vec<(&str, usize, &str)> = report
        .findings
        .iter()
        .map(|f| {
            (
                f.instance.as_deref().unwrap_or(""),
                f.line,
                f.rule_id.as_str(),
            )
        })
        .collect();
    assert_eq!(
        hits,
        vec![("ServerScriptService.Main", 5, "RL004")],
        "{report:?}"
    );
}
