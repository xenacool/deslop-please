use std::path::Path;

use crate::{TOOL, configured_keys, copy_directory, keys, run, run_without_path, workspace, write};

#[test]
fn runs_without_any_external_toolchain_on_path() {
    let workspace = workspace("field_leak", None, "no-tools");
    let result = run_without_path(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(
        result
            .stdout
            .contains("error[field-leak]: `RunQueue::items` is known outside `RunQueue`")
    );
    assert!(result.stderr.is_empty(), "{}", result.stderr);
}

#[test]
fn clean_workspace_exits_zero() {
    let workspace = workspace("clean", None, "clean");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(0));
    assert!(result.stdout.contains(&format!("{TOOL}: ok")));
}

#[test]
fn version_flag_prints_version() {
    let workspace = workspace("clean", None, "version");
    for flag in ["--version", "-V", "version"] {
        let result = run(&workspace, &[flag]);
        assert_eq!(result.code, Some(0), "{flag}");
        assert_eq!(
            result.stdout.trim(),
            format!("{TOOL} {}", env!("CARGO_PKG_VERSION")),
            "{flag}"
        );
        assert!(result.stderr.is_empty(), "{flag}");
    }
}

#[test]
fn json_output_reports_diagnostics() {
    let clean_workspace = workspace("clean", None, "json-clean");
    let result = run(&clean_workspace, &["--json"]);
    assert_eq!(result.code, Some(0));
    let value: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(value["ok"], true);
    assert_eq!(value["count"], 0);
    assert_eq!(value["fixed_allowed"], 0);
    assert_eq!(value["diagnostics"], serde_json::json!([]));

    let leak_workspace = workspace("field_leak", None, "json-field-leak");
    let result = run(&leak_workspace, &["--json"]);
    assert_eq!(result.code, Some(1));
    let value: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["count"], 2);
    let diagnostics = value["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2);
    assert!(
        diagnostics
            .iter()
            .all(|d| d["lint"] == "field-leak" && d["file"].is_string() && d["line"].is_number())
    );
}

#[test]
fn sarif_output_reports_diagnostics() {
    let clean_workspace = workspace("clean", None, "sarif-clean");
    let result = run(&clean_workspace, &["--sarif"]);
    assert_eq!(result.code, Some(0));
    let value: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(value["version"], "2.1.0");
    assert_eq!(
        value["$schema"],
        "https://json.schemastore.org/sarif-2.1.0.json"
    );
    let run_obj = &value["runs"][0];
    assert_eq!(run_obj["tool"]["driver"]["name"], TOOL);
    assert_eq!(
        run_obj["tool"]["driver"]["rules"].as_array().unwrap().len(),
        14
    );
    assert_eq!(run_obj["results"], serde_json::json!([]));

    let leak_workspace = workspace("field_leak", None, "sarif-field-leak");
    let result = run(&leak_workspace, &["--sarif"]);
    assert_eq!(result.code, Some(1));
    let value: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    let results = value["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| {
        r["ruleId"] == "field-leak"
            && r["level"] == "error"
            && r["partialFingerprints"]["deslop-please/v1"].is_string()
            && r["locations"][0]["physicalLocation"]["artifactLocation"]["uri"].is_string()
            && r["locations"][0]["physicalLocation"]["region"]["startLine"].is_number()
    }));

    let cycle_workspace = workspace("module_cycle", None, "sarif-module-cycle");
    let result = run(&cycle_workspace, &["--sarif"]);
    assert_eq!(result.code, Some(1));
    let value: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    let results = value["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["ruleId"], "module-cycle");
    assert_eq!(results[0]["relatedLocations"].as_array().unwrap().len(), 2);
}

#[test]
fn a_long_file_and_a_wide_directory_are_reported_until_they_are_split() {
    let workspace = workspace("clean", None, "layout");
    let kinds = workspace.join("src/kinds.rs");
    let original = std::fs::read_to_string(&kinds).unwrap();
    let padded = original.clone() + &"\n".repeat(2_000 - original.lines().count());
    std::fs::write(&kinds, &padded).unwrap();
    let socket = workspace.join("src/socket");
    let mod_rs = socket.join("mod.rs");
    let socket_mod = std::fs::read_to_string(&mod_rs).unwrap();
    let parts = |count: usize| {
        let declared: String = (1..=count).map(|n| format!("mod part{n};\n")).collect();
        std::fs::write(&mod_rs, declared + &socket_mod).unwrap();
        for n in 1..=count {
            let part = format!("pub struct Part{n};\n");
            std::fs::write(socket.join(format!("part{n}.rs")), part).unwrap();
        }
    };
    // 2,000 lines, and 15 files: at the most, not past it.
    parts(13);
    assert_eq!(keys(&workspace), Vec::<String>::new());

    parts(14);
    std::fs::write(&kinds, padded + "pub struct Late;\n").unwrap();
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(result.stdout.contains(
        "error[wide-directory]: `src/socket/` is wide: it holds 16 files and directories, \
         more than 15\n\
         \x20 --> src/socket/mod.rs:1:1\n\
         \x20 = note: 16 files: datagram.rs, mod.rs, part1.rs, part10.rs, part11.rs, \
         part12.rs, part13.rs, +9 more\n\
         \x20                        15\n\
         \x20   holds  ███████████████│█ 16\n"
    ));
    assert!(result.stdout.contains(
        "error[long-file]: `src/kinds.rs` is long: it has 2001 lines, more than 2000\n\
         \x20 --> src/kinds.rs:1:1\n"
    ));
    assert_eq!(
        keys(&workspace),
        ["long-file src/kinds.rs", "wide-directory src/socket/"]
    );

    let ignored = run(&workspace, &["--ignore=wide-directory"]);
    assert_eq!(ignored.code, Some(1));
    assert!(ignored.stdout.contains("error[long-file]"));
    assert!(!ignored.stdout.contains("error[wide-directory]"));

    let json = run(&workspace, &["--ignore", "wide-directory", "--json"]);
    assert_eq!(json.code, Some(1));
    let value: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
    assert_eq!(value["count"], 1);
    assert_eq!(value["diagnostics"][0]["lint"], "long-file");

    let sarif = run(
        &workspace,
        &["--ignore", "wide-directory,long-file", "--sarif"],
    );
    assert_eq!(sarif.code, Some(0));
    let value: serde_json::Value = serde_json::from_str(&sarif.stdout).unwrap();
    assert_eq!(value["runs"][0]["results"], serde_json::json!([]));

    let ignored_both = run(
        &workspace,
        &["--ignore", "wide-directory", "--ignore", "long-file"],
    );
    assert_eq!(ignored_both.code, Some(0));
    assert_eq!(ignored_both.stdout.trim(), format!("{TOOL}: ok"));
    assert_eq!(
        configured_keys(&workspace, &["--ignore", "wide-directory"]),
        ["long-file src/kinds.rs"]
    );

    let allow = workspace.with_extension("allow");
    std::fs::write(&allow, "wide-directory src/no-longer-present/\n").unwrap();
    let allowed = run(
        &workspace,
        &[
            "--allow",
            allow.to_str().unwrap(),
            "--ignore",
            "wide-directory,long-file",
        ],
    );
    assert_eq!(allowed.code, Some(0));
    assert_eq!(allowed.stdout.trim(), format!("{TOOL}: ok"));
}

#[test]
fn a_flat_cargo_workspace_of_many_members_is_not_wide() {
    let workspace = Path::new(env!("CARGO_TARGET_TMPDIR")).join("flat_workspace");
    if workspace.exists() {
        std::fs::remove_dir_all(&workspace).unwrap();
    }
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();
    for n in 1..=16 {
        let member = workspace.join(format!("crates/member{n}"));
        std::fs::create_dir_all(member.join("src")).unwrap();
        std::fs::write(
            member.join("Cargo.toml"),
            format!("[package]\nname = \"member{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        )
        .unwrap();
        std::fs::write(member.join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n").unwrap();
    }
    let result = run(&workspace, &["--lang", "rust"]);
    assert_eq!(result.code, Some(0), "{}", result.stdout);
    assert!(result.stdout.contains(&format!("{TOOL}: ok")));

    // A wide directory inside one member is still reported.
    let src = workspace.join("crates/member1/src");
    let declared: String = (1..=15).map(|n| format!("mod part{n};\n")).collect();
    std::fs::write(src.join("lib.rs"), declared).unwrap();
    for n in 1..=15 {
        std::fs::write(
            src.join(format!("part{n}.rs")),
            format!("pub struct Part{n};\n"),
        )
        .unwrap();
    }
    assert_eq!(
        configured_keys(&workspace, &["--lang", "rust"]),
        ["wide-directory crates/member1/src/"]
    );
}

#[test]
fn the_allow_file_suppresses_only_existing_entries_and_notes_what_is_fixed() {
    let workspace = workspace("field_leak", None, "allow");
    let allow = workspace.with_extension("allow");
    let allow = allow.to_str().unwrap();
    assert_eq!(run(&workspace, &["--update-allow", allow]).code, Some(0));
    let allowed = run(&workspace, &["--allow", allow]);
    assert_eq!(allowed.code, Some(0));
    assert!(allowed.stdout.contains(&format!("{TOOL}: ok")));

    let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/variants/field_leak/real");
    copy_directory(&real, &workspace);
    let fixed = run(&workspace, &["--allow", allow]);
    assert_eq!(fixed.code, Some(0));
    assert!(fixed.stdout.contains("2 allowed entries"));
    assert!(fixed.stdout.contains("now fixed"));

    let lib = workspace.join("src/lib.rs");
    let ring = "\npub mod ring {\n    pub struct A(pub Option<Box<B>>);\n    pub struct B(pub Option<Box<C>>);\n\
                pub struct C(pub Option<Box<D>>);\n    pub struct D(pub Option<Box<E>>);\n\
                pub struct E(pub Option<Box<F>>);\n    pub struct F(pub Option<Box<G>>);\n\
                pub struct G(pub Option<Box<H>>);\n    pub struct H(pub Option<Box<A>>);\n}\n";
    let with_ring = std::fs::read_to_string(&lib).unwrap() + ring;
    std::fs::write(&lib, with_ring).unwrap();
    let new = run(&workspace, &["--allow", allow]);
    assert_eq!(new.code, Some(1));
    assert!(new.stdout.contains("error[tangle]: 8 things"));
    assert!(!new.stdout.contains("field-leak"));
}

#[test]
fn outside_a_workspace_or_with_a_missing_language_reports_error() {
    let empty = std::env::temp_dir().join(format!("{TOOL}-not-a-workspace-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    let outside = run(&empty, &[]);
    std::fs::remove_dir_all(&empty).unwrap();
    assert_eq!(outside.code, Some(2));
    assert!(
        outside.stderr.contains(
            "no Rust, TypeScript, Go, Python, Swift, Java, Kotlin or C++ workspace found"
        ),
        "{}",
        outside.stderr
    );

    let typescript = workspace("typescript", None, "typescript-errors");
    let missing = run(&typescript, &["--lang", "rust"]);
    assert_eq!(missing.code, Some(2));
    assert!(
        missing.stderr.contains("no rust workspace found"),
        "{}",
        missing.stderr
    );

    let unknown = run(&typescript, &["--lang", "cobol"]);
    assert_eq!(unknown.code, Some(2));
    assert!(
        unknown.stderr.contains("'cobol' is not a language"),
        "{}",
        unknown.stderr
    );
}

#[test]
fn explicit_lang_discovers_standalone_typescript_and_python_respecting_gitignore() {
    let dir = std::env::temp_dir().join(format!("{TOOL}-standalone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write(&dir, ".gitignore", "ignored/\n");
    write(
        &dir,
        "scripts/helper.py",
        "def ok() -> int:\n    return 1\n",
    );
    write(&dir, "web/app.ts", "export const ok = 1;\n");
    write(&dir, "ignored/skip.ts", "export const skip = 2;\n");

    let py = run(&dir, &["--lang", "py"]);
    assert_eq!(py.code, Some(0), "{}", py.stderr);
    assert!(py.stderr.is_empty(), "{}", py.stderr);

    let ts = run(&dir, &["--lang", "ts"]);
    assert_eq!(ts.code, Some(0), "{}", ts.stderr);
    assert!(ts.stderr.is_empty(), "{}", ts.stderr);

    // Only gitignored or fixture files must not activate standalone discovery.
    let ignored_only =
        std::env::temp_dir().join(format!("{TOOL}-standalone-ignored-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ignored_only);
    write(&ignored_only, ".gitignore", "ignored/\n");
    write(&ignored_only, "ignored/skip.ts", "export const x = 1;\n");
    write(&ignored_only, "fixtures/sample.ts", "export const y = 2;\n");
    let skipped = run(&ignored_only, &["--lang", "ts"]);
    assert_eq!(skipped.code, Some(2));

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&ignored_only);
}
