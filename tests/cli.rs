//! End-to-end CLI tests (exit codes, formats, client-folder skipping).

use std::path::Path;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_remotelint"))
}

fn fixture(p: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(p)
        .to_string_lossy()
        .into_owned()
}

#[test]
fn exit_codes() {
    let out = bin()
        .arg(fixture("tests/vectors/rl001_unvalidated.luau"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let out = bin()
        .arg(fixture("tests/vectors/rl001_validated.luau"))
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let out = bin()
        .args([
            "--fail-on",
            "error",
            &fixture("tests/vectors/rl001_unvalidated.luau"),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let out = bin().arg(fixture("does/not/exist")).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn sarif_and_json_formats() {
    for fmt in ["json", "sarif"] {
        let out = bin()
            .args(["-f", fmt, &fixture("tests/vectors/rl004_sinks.luau")])
            .output()
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(v.is_object());
    }
}

#[test]
fn skips_client_folders() {
    let out = bin()
        .args(["-f", "json", &fixture("examples/rojo-game")])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stats"]["files_skipped_client"], 1);
    let out = bin()
        .args([
            "-f",
            "json",
            "--include-client",
            &fixture("examples/rojo-game"),
        ])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stats"]["files_skipped_client"], 0);
}

#[test]
fn list_rules() {
    let out = bin().arg("--list-rules").output().unwrap();
    let s = String::from_utf8_lossy(&out.stdout);
    for id in ["RL001", "RL002", "RL003", "RL004", "RL005", "RL006"] {
        assert!(s.contains(id));
    }
}

#[test]
fn summary_counts_files_with_findings() {
    // Regression (0.1.1): the summary used to print the number of scanned
    // files as "in N file(s)". The example project has 3 findings in 1 of 2
    // scanned files.
    let out = bin().arg(fixture("examples/rojo-game")).output().unwrap();
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(
        s.contains("3 findings in 1 script (2 warnings, 1 note)"),
        "unexpected summary: {s}"
    );
    assert!(
        s.contains("Scanned 2 scripts: 3 server handlers analysed"),
        "{s}"
    );
}

#[test]
fn text_report_has_fix_hints_and_no_colour_when_piped() {
    let esc = char::from(27u8);
    let out = bin().arg(fixture("examples/rojo-game")).output().unwrap();
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("How to fix:"), "{s}");
    assert!(s.contains("RL005 missing-rate-limit"), "{s}");
    assert!(s.contains("remotelint --explain RL002"), "{s}");
    assert!(
        !s.contains(esc),
        "piped output must not contain ANSI escapes: {s}"
    );
    let out = bin()
        .args(["--color", "always"])
        .arg(fixture("examples/rojo-game"))
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains(esc));
}

#[test]
fn explain_prints_the_rule_page() {
    let out = bin()
        .args(["--explain", "missing-rate-limit"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.starts_with("# RL005 `missing-rate-limit`"), "{s}");
    assert!(s.contains("## How to fix"), "{s}");
    let out = bin().args(["--explain", "RL999"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn rojo_project_file_as_path_scans_its_folder() {
    let out = bin()
        .arg(fixture("examples/rojo-game/default.project.json"))
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{s}");
    assert!(s.contains("3 findings in 1 script"), "{s}");
    assert!(!s.contains("parse error"), "{s}");
}

fn json_of(args: &[&str]) -> serde_json::Value {
    let out = bin().args(args).output().unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn rojo_project_classifies_folders() {
    let root = fixture("tests/data/rojo-place");
    // With default.project.json: src/player (StarterPlayerScripts) is skipped,
    // src/client (mounted in ServerScriptService) is scanned.
    let v = json_of(&["-f", "json", &root]);
    assert_eq!(v["stats"]["files_scanned"], 2);
    assert_eq!(v["stats"]["files_skipped_client"], 1);
    assert_eq!(v["rojo_projects"].as_array().unwrap().len(), 1);
    let paths: Vec<&str> = v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"src/client/Remotes.lua"), "{paths:?}");

    // Scanning a sub-folder still finds the project in a parent directory.
    let v = json_of(&["-f", "json", &format!("{root}/src")]);
    assert_eq!(v["stats"]["files_scanned"], 2);

    // Name heuristics only: src/client is skipped, src/player is scanned.
    let v = json_of(&["-f", "json", "--no-project", &root]);
    assert_eq!(v["stats"]["files_scanned"], 2);
    assert_eq!(v["stats"]["files_skipped_client"], 1);
    assert!(v["findings"].as_array().unwrap().is_empty());
    assert!(v["rojo_projects"].as_array().unwrap().is_empty());

    // Explicit project file.
    let v = json_of(&[
        "-f",
        "json",
        "--project",
        &format!("{root}/default.project.json"),
        &format!("{root}/src"),
    ]);
    assert_eq!(v["stats"]["files_skipped_client"], 1);
    assert_eq!(v["findings"].as_array().unwrap().len(), 3);
}

/// Two project files named as paths: each folder is classified by its own
/// project, in either order. Before 0.5.1 the first one was used for both.
#[test]
fn each_project_file_argument_uses_its_own_project() {
    let place = fixture("tests/data/rojo-place/default.project.json");
    let dir = std::env::temp_dir().join(format!("remotelint-cli-twoproj-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("code")).unwrap();
    // `code` is mounted in StarterPlayerScripts: client code.
    std::fs::write(
        dir.join("game.project.json"),
        "{ \"name\": \"p2\", \"tree\": { \"$className\": \"DataModel\", \"StarterPlayer\": { \"StarterPlayerScripts\": { \"$path\": \"code\" } } } }",
    )
    .unwrap();
    std::fs::write(dir.join("code/H.lua"), BAD_HANDLER).unwrap();
    let p2 = dir.join("game.project.json").to_string_lossy().into_owned();
    for args in [[p2.as_str(), place.as_str()], [place.as_str(), p2.as_str()]] {
        let v = json_of(&["-f", "json", args[0], args[1]]);
        assert_eq!(v["rojo_projects"].as_array().unwrap().len(), 2, "{v}");
        assert_eq!(v["stats"]["files_skipped_client"], 2, "{v}");
        let findings = v["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 3, "{v}");
        assert!(
            findings
                .iter()
                .all(|f| f["path"] == "src/client/Remotes.lua"),
            "{v}"
        );
        assert!(v["warnings"].as_array().unwrap().is_empty(), "{v}");
    }
    // `--project` names another file: the project-file argument still uses
    // its own project, with a warning.
    let v = json_of(&["-f", "json", "--project", &place, &p2]);
    assert_eq!(v["stats"]["files_skipped_client"], 1, "{v}");
    assert!(v["findings"].as_array().unwrap().is_empty(), "{v}");
    let w = v["warnings"].to_string();
    assert!(w.contains("is scanned with its own project file"), "{w}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_project_file_is_a_usage_error() {
    let out = bin()
        .args(["--project", "does-not-exist.project.json", "."])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn unusable_explicit_project_is_a_usage_error() {
    let dir = temp_place("badproject");
    let root = dir.to_string_lossy().into_owned();
    for (name, text) in [
        ("invalid.json", "{ not json"),
        ("notree.project.json", "{ \"name\": \"p\" }"),
        ("array.project.json", "[1, 2]"),
    ] {
        let file = dir.join(name);
        std::fs::write(&file, text).unwrap();
        let out = bin()
            .args(["--project", &file.to_string_lossy(), &root])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{name}");
        // The same file named in the config file.
        std::fs::write(
            dir.join("remotelint.toml"),
            format!(
                "rojo_project = {name:?}
"
            ),
        )
        .unwrap();
        let out = bin()
            .args([
                "--config",
                &dir.join("remotelint.toml").to_string_lossy(),
                &root,
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "config {name}");
    }
    // A config `rojo_project` that does not exist is an error too.
    std::fs::write(
        dir.join("remotelint.toml"),
        "rojo_project = \"nope.json\"
",
    )
    .unwrap();
    let out = bin()
        .args([
            "--config",
            &dir.join("remotelint.toml").to_string_lossy(),
            &root,
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_rojo_project_is_relative_to_the_config_file() {
    let dir = temp_place("cfgrel");
    std::fs::write(
        dir.join("place.project.json"),
        "{ \"name\": \"p\", \"tree\": { \"$className\": \"DataModel\", \"ServerScriptService\": { \"$path\": \"src/client\" } } }",
    )
    .unwrap();
    std::fs::write(
        dir.join("remotelint.toml"),
        "rojo_project = \"place.project.json\"
",
    )
    .unwrap();
    // Run from another directory: the path is resolved against the config's folder.
    let out = bin()
        .current_dir(std::env::temp_dir())
        .args([
            "-f",
            "json",
            "--config",
            &dir.join("remotelint.toml").to_string_lossy(),
            &dir.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(out.status.code().is_some_and(|c| c < 2), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stats"]["files_scanned"], 2, "{v}");
    assert!(v["warnings"].as_array().unwrap().is_empty(), "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

const BAD_HANDLER: &str = "game.ReplicatedStorage.R.OnServerEvent:Connect(function(player, amount)\n\tplayer.leaderstats.Coins.Value += amount\nend)\n";

fn temp_place(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("remotelint-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src/client")).unwrap();
    std::fs::write(dir.join(".git"), "").unwrap();
    std::fs::write(dir.join("src/client/X.server.lua"), BAD_HANDLER).unwrap();
    std::fs::write(dir.join("src/client/Y.lua"), BAD_HANDLER).unwrap();
    dir
}

#[test]
fn server_scripts_in_client_folders_are_scanned_without_project() {
    let dir = temp_place("heuristic");
    let v = json_of(&["-f", "json", &dir.to_string_lossy()]);
    assert_eq!(v["stats"]["files_scanned"], 1);
    assert_eq!(v["stats"]["files_skipped_client"], 1);
    assert_eq!(v["findings"][0]["path"], "src/client/X.server.lua");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn jsonc_project_and_project_directory() {
    let dir = temp_place("jsonc");
    // JSONC (comments, trailing commas) with a BOM, as Rojo accepts it.
    std::fs::write(
        dir.join("default.project.jsonc"),
        "\u{feff}{\n  // place\n  \"name\": \"p\",\n  \"tree\": {\n    \"$className\": \"DataModel\",\n    \"ServerScriptService\": { \"$path\": \"src/client\", },\n  },\n}\n",
    )
    .unwrap();
    let root = dir.to_string_lossy().into_owned();
    let v = json_of(&["-f", "json", &root]);
    assert_eq!(v["stats"]["files_scanned"], 2, "{v}");
    assert_eq!(v["rojo_projects"].as_array().unwrap().len(), 1);
    // `--project <dir>` means the directory's default project file.
    let v = json_of(&["-f", "json", "--project", &root, &root]);
    assert_eq!(v["stats"]["files_scanned"], 2, "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn project_warnings_show_plain_paths() {
    let dir = temp_place("warn");
    std::fs::write(dir.join("default.project.json"), "{ not json").unwrap();
    let v = json_of(&["-f", "json", &dir.to_string_lossy()]);
    let w = v["warnings"][0].as_str().unwrap();
    assert!(!w.contains(r"\?\") && !w.starts_with("//?/"), "{w}");
    assert!(
        w.contains("default.project.json: invalid Rojo project JSON"),
        "{w}"
    );
    // Falls back to the name heuristics.
    assert_eq!(v["stats"]["files_scanned"], 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A folder with one clean file, one unparsable file, one file that crashed
/// the parser, one with a UTF-8 byte order mark and one binary file.
fn hostile_place() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("remotelint-cli-hostile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".git"), "").unwrap();
    std::fs::write(dir.join("Clean.server.lua"), "print(1)\n").unwrap();
    std::fs::write(dir.join("Broken.server.lua"), "local function (\n").unwrap();
    std::fs::write(
        dir.join("Crash.server.lua"),
        [b'r', b'=', b'r', b':', b':', b'e', 92],
    )
    .unwrap();
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice(b"R.A.OnServerEvent:Connect(function(p, a) return a.Price end)\n");
    std::fs::write(dir.join("Bom.server.lua"), bom).unwrap();
    std::fs::write(dir.join("Blob.server.lua"), [0xFF, 0xFE, 0, 1, 2, 0x80]).unwrap();
    dir
}

#[test]
fn files_that_cannot_be_analysed_fail_the_run_unless_allowed() {
    let dir = hostile_place();
    let d = dir.to_string_lossy().into_owned();
    let out = bin().args(["-f", "json", &d]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stats"]["files_scanned"], 5);
    let failures: Vec<&str> = v["parse_failures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        failures,
        ["Blob.server.lua", "Broken.server.lua", "Crash.server.lua"]
    );
    // The BOM file is analysed; the other files do not stop the scan.
    let findings = v["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["path"], "Bom.server.lua");
    // No raw panic output from the parser crash.
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("panicked"), "{stderr}");

    // Only the finding is left when parse errors are allowed.
    let out = bin()
        .args(["--allow-parse-errors", "--fail-on", "error", &d])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let out = bin().args(["--allow-parse-errors", &d]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let out = bin().args(["--fail-on", "never", &d]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("3 scripts not analysed (see above)"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn library_messages_name_the_library_and_chained_object() {
    let text = |v: &str| {
        let out = bin().arg(fixture(v)).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let packet = text("tests/vectors/lib_packet.luau");
    assert!(
        packet.contains("Packet OnServerEvent handler for `useItem`"),
        "{packet}"
    );
    // A plain RemoteEvent next to a Packet object keeps the plain label.
    assert!(
        packet.contains("OnServerEvent handler for `Remotes.Sell`")
            && !packet.contains("Packet OnServerEvent handler for `Remotes.Sell`"),
        "{packet}"
    );
    let bridge = text("tests/vectors/lib_bridgenet2_ratelimit.luau");
    assert!(
        bridge.contains("BridgeNet2 handler for `BridgeNet2.ServerBridge(\"Gift\")`"),
        "{bridge}"
    );
    let warp = text("tests/vectors/lib_warp.luau");
    assert!(
        warp.contains("Warp handler for `Warp.Server(\"Chained\")`"),
        "{warp}"
    );
}

#[test]
fn text_report_escapes_control_characters_in_messages() {
    // A parse error echoes the offending character; before 0.6.2 a NUL or
    // ESC byte in a .luau file reached stdout raw (the JSON escaped it).
    let dir = std::env::temp_dir().join(format!("rl-ctrl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("bad.luau");
    std::fs::write(&file, b"local a = 1\n\x00\x1b[31m\n").unwrap();
    let out = bin()
        .args(["--color", "never"])
        .arg(&file)
        .output()
        .unwrap();
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("parse error"), "{s}");
    assert!(
        !s.chars().any(|c| c.is_control() && c != '\n'),
        "raw control character in {s:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `--init` writes a commented config that parses and changes nothing, and
/// never overwrites an existing one.
#[test]
fn init_writes_a_commented_config_once() {
    let dir = std::env::temp_dir().join(format!("rl-init-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = bin().arg("--init").current_dir(&dir).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let text = std::fs::read_to_string(dir.join("remotelint.toml")).unwrap();
    assert!(text.contains("# rate_limiters"));
    remotelint::Config::from_toml_str(&text).unwrap();
    let out = bin().arg("--init").current_dir(&dir).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("already exists"));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A typo in a suppression comment is reported and hides nothing.
#[test]
fn malformed_suppression_is_reported() {
    let dir = std::env::temp_dir().join(format!("rl-sup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("h.server.luau");
    std::fs::write(
        &file,
        "local R = game.ReplicatedStorage.Remote\nR.OnServerEvent:Connect(function(player, amount)\n\t-- remotelint-ignore: RL05\n\tplayer.leaderstats.Coins.Value += amount\nend)\n",
    )
    .unwrap();
    let out = bin().arg(&file).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stdout.contains("RL004"), "{stdout}");
    assert!(stderr.contains("unknown rule `RL05`"), "{stderr}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `sinks` and `listeners` in remotelint.toml: a client value that reaches a
/// game's own money or damage helper is reported, and a handler registered
/// through the game's own wrapper is found.
#[test]
fn custom_sinks_and_listeners() {
    let dir = std::env::temp_dir().join(format!("rl-custom-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Shop.server.luau");
    std::fs::write(
        &file,
        r#"local R = game.ReplicatedStorage.Remotes
NetworkGuard.Listen(R.Pay, function(player, cost)
	if Cooldown.active(player) then return end
	if typeof(cost) ~= "number" or cost ~= cost then return end
	removeMoney(player, cost)
end)
NetworkGuard.Listen(R.PayChecked, function(player, cost)
	if Cooldown.active(player) then return end
	if typeof(cost) ~= "number" or cost ~= cost then return end
	if cost < 1 or cost > 500 then return end
	removeMoney(player, cost)
end)
R.Hit.OnServerEvent:Connect(function(player, amount)
	if Cooldown.active(player) then return end
	if typeof(amount) ~= "number" or amount ~= amount then return end
	if amount > 10 then return end
	Combat:damage(player, amount)
end)
"#,
    )
    .unwrap();
    let run = |config: &str| {
        let cfg = dir.join("remotelint.toml");
        std::fs::write(&cfg, config).unwrap();
        let out = bin()
            .args(["--format", "json", "--fail-on", "never", "--config"])
            .arg(&cfg)
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let lines = |v: &serde_json::Value| -> Vec<u64> {
        v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["rule_id"] == "RL004")
            .map(|f| f["line"].as_u64().unwrap())
            .collect()
    };
    // Nothing configured: the wrapper is unknown and the helpers are plain calls.
    let plain = run("");
    assert_eq!(plain["stats"]["handlers"], 1);
    assert!(lines(&plain).is_empty(), "{plain}");
    // Configured: `removeMoney` needs a lower bound; any client value to `damage` is wrong.
    let cfg = run(
        "sinks = [\"removeMoney=decrease\", \"*.damage=always\"]\nlisteners = [\"NetworkGuard.Listen\"]\n",
    );
    assert_eq!(cfg["stats"]["handlers"], 3);
    assert_eq!(lines(&cfg), vec![5, 17]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Remotes without a recognised handler: the report says how to register
/// a wrapper.
#[test]
fn zero_handlers_hint_names_the_listeners_setting() {
    let dir = std::env::temp_dir().join(format!("rl-hint-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Net.server.luau");
    std::fs::write(
        &file,
        "local R = Instance.new(\"RemoteEvent\")\nGuard.on(R, function(player, x)\n\tplayer.leaderstats.Coins.Value += x\nend)\nR:FireAllClients(1)\n",
    )
    .unwrap();
    let out = bin().arg(&file).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("`listeners`"), "{stdout}");
    // Registered: the hint goes away and the handler is analysed.
    let cfg = dir.join("remotelint.toml");
    std::fs::write(&cfg, "listeners = [\"Guard.on\"]\n").unwrap();
    let out = bin().arg("--config").arg(&cfg).arg(&file).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("`listeners`"), "{stdout}");
    assert!(stdout.contains("RL004"), "{stdout}");
    std::fs::remove_dir_all(&dir).unwrap();
}
