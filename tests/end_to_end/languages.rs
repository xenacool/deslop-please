use std::path::Path;

use crate::{configured_keys, keys, run, run_without_path, start_with_byte_order_mark, workspace};

#[test]
fn a_typescript_workspace_reports_its_cycles_tangles_and_leaks() {
    let workspace = workspace("typescript", None, "typescript");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    // The `clock` and `queue` cycle exists only through both a `tsconfig`
    // path (`@/clock`) and a barrel: `queue/index.ts` re-exports `ring`,
    // `ring` imports `@/clock`, and `clock` imports `./queue`.
    assert!(
        result
            .stdout
            .contains("error[module-cycle]: 2 modules in `web/src` use each other in a circle")
    );
    assert!(
        result
            .stdout
            .contains("error[tangle]: 2 things know each other in a circle, across 2 modules")
    );
    // The two leaks are read through `@/queue/ring`, so they need the alias too.
    assert!(result.stdout.contains(
        "error[field-leak]: `Ring::items` is known outside `Ring`: 2 places in 2 modules"
    ));
    assert!(result.stdout.contains(
        "    web/src/queue/ring/Ring\n\
         \x20     items ◀━┳━ 1  web/src/sched/policy\n\
         \x20             ┗━ 1  web/src/sched/report\n\
         \x20     also known outside: head\n\
         \x20     kept: limit\n"
    ));
    assert_eq!(
        keys(&workspace),
        [
            "field-leak web/src/queue/ring/Ring::head",
            "field-leak web/src/queue/ring/Ring::items",
            "module-cycle web/src/clock,web/src/queue",
            "module-cycle web/src/kernel/tasks,web/src/kernel/timers",
            "tangle web/src/clock/tick,web/src/queue/ring/Ring",
        ]
    );
}

#[test]
fn a_typescript_config_that_cannot_be_loaded_is_warned_about_and_its_files_still_checked() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("unresolved-tsconfig");
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    let app = root.join("app");
    std::fs::create_dir_all(app.join("src/a")).unwrap();
    std::fs::create_dir_all(app.join("src/b")).unwrap();
    std::fs::create_dir_all(root.join("healthy")).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"private":true,"workspaces":["app","healthy"]}"#,
    )
    .unwrap();
    std::fs::write(app.join("package.json"), r#"{"name":"app"}"#).unwrap();
    std::fs::write(root.join("healthy/package.json"), r#"{"name":"healthy"}"#).unwrap();
    std::fs::write(root.join("healthy/index.ts"), "export const version = 1;").unwrap();
    std::fs::write(
        app.join("src/a/a.ts"),
        "import { b } from '../b/b'; export const a = (): number => b() + 1;",
    )
    .unwrap();
    std::fs::write(
        app.join("src/b/b.ts"),
        "import { a } from '../a/a'; export const b = (): number => a() - 1;",
    )
    .unwrap();

    let check = || run(&root, &["--lang", "ts"]);
    let config = app.join("tsconfig.json");
    for missing in ["./missing.json", "@scope/config/tsconfig"] {
        std::fs::write(
            &config,
            format!(r#"{{"extends":"{missing}","include":["src/**/*"]}}"#),
        )
        .unwrap();
        // As on a fresh checkout, with no `node_modules` to resolve from.
        let unloaded = check();
        assert_eq!(unloaded.code, Some(1), "{}", unloaded.stderr);
        assert!(unloaded.stdout.contains("error[module-cycle]"));
        let warnings: Vec<&str> = unloaded
            .stderr
            .lines()
            .filter(|line| line.contains("warning: cannot load the TypeScript config of `app/src/"))
            .collect();
        assert_eq!(warnings.len(), 1, "{}", unloaded.stderr);
        assert!(warnings[0].contains(missing.trim_start_matches("./")));
    }

    std::fs::write(app.join("base.json"), "{}").unwrap();
    std::fs::write(
        &config,
        r#"{"extends":"./base.json","include":["src/**/*"]}"#,
    )
    .unwrap();
    let cycle = check();
    assert_eq!(cycle.code, Some(1));
    assert!(cycle.stdout.contains("error[module-cycle]"));
    assert!(!cycle.stderr.contains("warning"), "{}", cycle.stderr);

    std::fs::write(app.join("src/b/b.ts"), "export const b = (): number => 0;").unwrap();
    let clean = check();
    assert_eq!(clean.code, Some(0));
    assert!(clean.stdout.contains("deslop-please: ok"));
}

#[test]
fn typescript_array_mutation_untyped_getters_and_default_class_leaks_are_caught() {
    let workspace = workspace("typescript", None, "typescript-regressions");
    // Mutating an array field via `.push()` leaks `items`, and an untyped getter
    // returning an array field leaks `items` too.
    std::fs::write(
        workspace.join("src/queue/ring.ts"),
        "export default class Ring {\n\
           items: number[] = [];\n\
           limit: number = 8;\n\
           full(): boolean { return this.items.length >= this.limit; }\n\
           get itemsRef() { return this.items; }\n\
         }\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/queue/index.ts"),
        "export { default as Ring } from './ring';\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/clock.ts"),
        "export function tick(): number { return 1; }\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/sched/policy.ts"),
        "import Ring from '@/queue/ring';\n\
         export function admit(ring: Ring): void { ring.items.push(1); }\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/sched/report.ts"),
        "import Ring from '@/queue/ring';\n\
         export function peek(ring: Ring): number[] { return ring.itemsRef; }\n",
    )
    .unwrap();
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(
        result.stdout.contains(
            "error[field-leak]: `Ring::items` is known outside `Ring`: 2 places in 2 modules"
        ),
        "{}",
        result.stdout
    );
}

#[test]
fn a_supertype_or_a_thrown_type_is_a_use_of_its_module() {
    // `Alpha` calls `Beta()`; each `Beta` names its module only in its header.
    let cycle = "module-cycle demo.com.example.a,demo.com.example.b";
    let a = "src/main/java/com/example/a";
    let java = "src/main/java/com/example/b/Beta.java";
    let header = "package com.example.b;\n\nimport com.example.a.*;\n\n";
    let variants = [
        (
            "extends",
            java,
            format!("{header}public class Beta extends Alpha {{}}\n"),
        ),
        (
            "implements",
            java,
            format!(
                "{header}public class Beta implements Api {{\n    public void call() {{}}\n}}\n"
            ),
        ),
        (
            "throws",
            java,
            format!("{header}public class Beta {{\n    void check() throws Fault {{}}\n}}\n"),
        ),
        (
            "kotlin",
            "src/main/kotlin/com/example/b/Beta.kt",
            "package com.example.b\n\nimport com.example.a.Api\n\n\
             class Beta : Api {\n    override fun call() {}\n}\n"
                .to_owned(),
        ),
    ];
    for (name, path, source) in variants {
        let workspace = workspace("jvm", None, &format!("jvm_supertype_{name}"));
        std::fs::remove_file(workspace.join(java)).unwrap();
        std::fs::create_dir_all(workspace.join(a)).unwrap();
        std::fs::write(
            workspace.join(a).join("Api.java"),
            "package com.example.a;\n\npublic interface Api {\n    void call();\n}\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join(a).join("Fault.java"),
            "package com.example.a;\n\npublic class Fault extends Exception {}\n",
        )
        .unwrap();
        let file = workspace.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, source).unwrap();
        assert!(keys(&workspace).iter().any(|key| key == cycle), "{name}");
    }
}

#[test]
fn a_go_workspace_reports_a_field_leak_and_a_tangle_and_skips_test_files() {
    let workspace = workspace("go", None, "go");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(result.stdout.contains(
        "error[field-leak]: `Queue::Items` is known outside `Queue`: 1 place in 1 module"
    ));
    assert!(result.stdout.contains(
        "    example.com/demo/queue/Queue\n\
         \x20     Items ◀━━━ 1  example.com/demo/app\n\
         \x20     kept: limit\n"
    ));
    assert!(result.stdout.contains(
        "error[tangle]: 8 things know each other in a circle, all in `example.com/demo/ring`"
    ));
    // `app_test.go` writes the field too, but test code never counts.
    assert!(!result.stdout.contains("app_test.go"), "{}", result.stdout);
    assert_eq!(
        keys(&workspace),
        [
            "field-leak example.com/demo/queue/Queue::Items",
            "tangle example.com/demo/ring/A,example.com/demo/ring/B,\
             example.com/demo/ring/C,example.com/demo/ring/D,example.com/demo/ring/E,\
             example.com/demo/ring/F,example.com/demo/ring/G,example.com/demo/ring/H",
        ]
    );
}

#[test]
fn a_go_file_that_is_not_utf8_keeps_its_diagnostics() {
    let workspace = workspace("go", None, "go-invalid-utf8");
    let expected = keys(&workspace);
    assert_eq!(expected.len(), 2);

    let path = workspace.join("app/app.go");
    let mut source = std::fs::read(&path).unwrap();
    source.extend_from_slice(b"\n// caf\xe9\n");
    std::fs::write(&path, source).unwrap();

    // A file that a decoder rejects is read lossily, so it still reports.
    assert_eq!(keys(&workspace), expected);
}

#[test]
fn a_python_workspace_reports_its_cycle_tangle_property_leak_and_skips_test_files() {
    let workspace = workspace("python", None, "python");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(
        result
            .stdout
            .contains("error[module-cycle]: 2 modules in `app` use each other in a circle")
    );
    assert!(
        result
            .stdout
            .contains("error[tangle]: 2 things know each other in a circle, across 2 modules")
    );
    assert!(result.stdout.contains(
        "error[field-leak]: `RunQueue::items` is known outside `RunQueue`: 1 place in 1 module"
    ));
    // The property getter hands the list out: `app/queue/__init__.py` and
    // `app/__init__.py` re-export the class the consumer imports it from.
    assert!(result.stdout.contains(
        "    app.queue.ring.RunQueue\n\
         \x20     items ◀━━━ 1  app.consumer\n\
         \x20     kept: _limit\n"
    ));
    assert!(
        result.stdout.contains("through `contents`"),
        "{}",
        result.stdout
    );
    // `tests/test_queue.py` writes the field too, but test code never counts.
    assert!(
        !result.stdout.contains("test_queue.py"),
        "{}",
        result.stdout
    );
    assert_eq!(
        keys(&workspace),
        [
            "field-leak app.queue.ring.RunQueue::items",
            "module-cycle app.a,app.b",
            "tangle app.a.Alpha,app.b.Beta",
        ]
    );
}

#[test]
fn a_java_and_kotlin_build_is_one_workspace_whose_languages_use_each_other() {
    let cycle = "module-cycle demo.com.example.a,demo.com.example.b";
    let tangle = "tangle demo.com.example.a.Alpha,demo.com.example.b.Beta";
    let leak = "field-leak demo.com.example.queue.Queue::items";
    let kotlin_clock = "time-in-test demo.com.example.app.AppTest::clearsTheQueue";
    let java_clock = "time-in-test demo.com.example.queue.QueueTest::fillsUp";
    let workspace = workspace("jvm", None, "jvm");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    // A Kotlin class and a Java class import each other.
    assert!(result.stdout.contains(
        "error[module-cycle]: 2 modules in `demo.com.example` use each other in a circle"
    ));
    // Kotlin code writes the list a Java getter hands out.
    assert!(result.stdout.contains(
        "error[field-leak]: `Queue::items` is known outside `Queue`: 1 place in 1 module"
    ));
    assert!(result.stdout.contains(
        "    demo.com.example.queue.Queue\n\
         \x20     items ◀━━━ 1  demo.com.example.app\n\
         \x20     kept: limit\n"
    ));
    // The tests write it too, but test code never counts.
    assert!(!result.stdout.contains("AppTest.kt:8"), "{}", result.stdout);
    assert!(
        !result.stdout.contains("QueueTest.java:7"),
        "{}",
        result.stdout
    );
    let mut all = vec![leak, cycle, tangle, kotlin_clock, java_clock];
    all.sort_unstable();
    assert_eq!(keys(&workspace), all);
    assert_eq!(
        configured_keys(&workspace, &["--lang", "java"]),
        [java_clock]
    );
    assert_eq!(
        configured_keys(&workspace, &["--lang", "kt"]),
        [kotlin_clock]
    );
}

#[test]
fn an_import_of_a_class_several_builds_declare_takes_the_importing_build_or_none() {
    // `backend` and `frontend` each declare `com.example.service.Application`.
    // `frontend` writes its own; `tools` declares none, so its import could
    // mean either, and binds to nothing rather than to a guess.
    let workspace = workspace("jvm_builds", None, "jvm_builds");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1), "{}", result.stderr);
    assert!(
        result.stdout.contains(
            "    frontend.com.example.service.Application\n\
             \x20     items ◀━━━ 1  frontend.com.example.engine\n"
        ),
        "{}",
        result.stdout
    );
    assert!(!result.stdout.contains("backend"), "{}", result.stdout);
    assert!(!result.stdout.contains("Cli.java"), "{}", result.stdout);
    assert_eq!(
        keys(&workspace),
        ["field-leak frontend.com.example.service.Application::items"]
    );
}

#[test]
fn an_expression_nested_thousands_deep_is_read_to_its_end() {
    let workspace = workspace("jvm", None, "jvm_deep");
    // A thread's own stack ends about a thousand levels down.
    let terms = vec!["1"; 5_000].join(" + ");
    let java = workspace.join("src/main/java/com/example/b/Deep.java");
    std::fs::write(
        &java,
        format!(
            "package com.example.b;\n\nclass Deep {{\n    int sum() {{ return {terms}; }}\n}}\n"
        ),
    )
    .unwrap();
    let kotlin = workspace.join("src/main/kotlin/com/example/a/Deep.kt");
    std::fs::write(
        &kotlin,
        format!("package com.example.a\n\nfun sum(): Int = {terms}\n"),
    )
    .unwrap();
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1), "{}", result.stderr);
    assert!(result.stdout.contains("error[module-cycle]"));
}

#[test]
fn a_byte_order_mark_before_the_package_keeps_a_file_in_its_package() {
    // Editors on Windows start a UTF-8 file with U+FEFF.
    let workspace = workspace("jvm", None, "jvm_bom");
    start_with_byte_order_mark(
        &workspace,
        &[
            "settings.gradle.kts",
            "src/main/kotlin/com/example/a/Alpha.kt",
            "src/main/java/com/example/b/Beta.java",
        ],
    );
    let keys = keys(&workspace);
    assert!(
        keys.iter()
            .any(|key| key == "module-cycle demo.com.example.a,demo.com.example.b"),
        "{keys:?}"
    );
    assert!(
        keys.iter()
            .any(|key| key == "tangle demo.com.example.a.Alpha,demo.com.example.b.Beta"),
        "{keys:?}"
    );
}

#[test]
fn a_byte_order_mark_before_a_manifest_changes_no_finding() {
    for (fixture, files) in [
        ("go", &["go.mod"][..]),
        ("typescript", &["package.json"][..]),
        ("mixed", &["go.mod", "package.json", "web/package.json"][..]),
    ] {
        let plain = keys(&workspace(
            fixture,
            None,
            &format!("manifest_{fixture}_plain"),
        ));
        assert!(!plain.is_empty(), "{fixture}");
        let marked = workspace(fixture, None, &format!("manifest_{fixture}_bom"));
        start_with_byte_order_mark(&marked, files);
        assert_eq!(keys(&marked), plain, "{fixture}");
    }
}

#[test]
fn a_member_no_one_can_place_may_be_the_field_however_it_is_reached() {
    // `RunQueue` keeps `_limit` to itself, so handing out `items` is a leak.
    let leak = "field-leak app.queue.ring.RunQueue::items";
    let untouched = workspace("python", None, "python_unplaced_untouched");
    assert!(keys(&untouched).iter().any(|key| key == leak));
    // Code that reads a `_limit` from a value of unknown type may be reading
    // the field: through a local or through a subscript alike.
    for (name, read) in [("local", "queue._limit"), ("subscript", "queue[0]._limit")] {
        let workspace = workspace("python", None, &format!("python_unplaced_{name}"));
        let consumer = workspace.join("app/consumer.py");
        let mut source = std::fs::read_to_string(&consumer).unwrap();
        source.push_str(&format!("\n\ndef first_limit(queue):\n    return {read}\n"));
        std::fs::write(consumer, source).unwrap();
        assert!(!keys(&workspace).iter().any(|key| key == leak), "{read}");
    }
}

#[test]
fn a_mixed_workspace_reports_every_language_and_lang_chooses_one() {
    let go = "field-leak example.com/mixed/gosvc/Queue::Items";
    let rust = "field-leak core::ring::Ring::items";
    let python = "module-cycle pysvc.a,pysvc.b";
    let typescript = "module-cycle web/src/a,web/src/b";
    let workspace = workspace("mixed", None, "mixed");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(
        result
            .stdout
            .contains("error[field-leak]: `Ring::items` is known outside `Ring`")
    );
    assert!(
        result
            .stdout
            .contains("error[field-leak]: `Queue::Items` is known outside `Queue`")
    );
    assert!(
        result
            .stdout
            .contains("error[module-cycle]: 2 modules in `web/src` use each other in a circle")
    );
    assert!(
        result
            .stdout
            .contains("error[module-cycle]: 2 modules in `pysvc` use each other in a circle")
    );
    assert_eq!(keys(&workspace), [rust, go, python, typescript]);
    assert_eq!(configured_keys(&workspace, &["--lang", "rust"]), [rust]);
    assert_eq!(configured_keys(&workspace, &["--lang", "go"]), [go]);
    assert_eq!(configured_keys(&workspace, &["--lang", "python"]), [python]);
    assert_eq!(configured_keys(&workspace, &["--lang", "ts"]), [typescript]);
    assert_eq!(
        configured_keys(&workspace, &["--lang", "javascript"]),
        [typescript]
    );
    assert_eq!(
        configured_keys(&workspace, &["--lang=rs,ts"]),
        [rust, typescript]
    );
    assert_eq!(configured_keys(&workspace, &["--lang=go,py"]), [go, python]);
}

#[test]
fn swift_workspace_reports_field_leaks_and_time_in_test_without_spawning_swift() {
    let swift = workspace("swift", None, "swift-end-to-end");
    let result = run_without_path(&swift, &["--lang", "swift"]);
    assert_eq!(result.code, Some(1), "stderr: {}", result.stderr);
    assert_eq!(
        keys(&swift),
        [
            "field-leak Core/Queue/Queue::buffer",
            "field-leak Core/Queue/Queue::items",
            "time-in-test ShopTests/ShopTests::testPushWaits",
        ]
    );
}

#[test]
fn xcode_project_fallback_lints_swift_directories_end_to_end() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("swift-xcode-end-to-end");
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(dir.join("Demo.xcodeproj")).unwrap();
    std::fs::write(
        dir.join("Demo.xcodeproj/project.pbxproj"),
        "// !$*UTF8*$!\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("Demo/Alpha")).unwrap();
    std::fs::create_dir_all(dir.join("Demo/Beta")).unwrap();
    std::fs::write(
        dir.join("Demo/Alpha/Alpha.swift"),
        "struct Alpha { let beta: Beta }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Demo/Beta/Beta.swift"),
        "struct Beta { let alpha: Alpha }\n",
    )
    .unwrap();

    let result = run_without_path(&dir, &[]);
    assert_eq!(result.code, Some(1), "stderr: {}", result.stderr);
    assert_eq!(
        keys(&dir),
        [
            "module-cycle Demo/Alpha,Demo/Beta",
            "tangle Demo/Alpha/Alpha,Demo/Beta/Beta",
        ]
    );
}

#[test]
fn cpp_calls_bind_to_their_out_of_line_method_definitions() {
    let root = workspace("cpp", None, "cpp-methods");
    let ir = root.join("program.jsonl");
    let path = ir.to_str().unwrap();
    let write = run_without_path(&root, &["--lang", "c++", "--write-ir", path]);
    assert_eq!(write.code, Some(0), "{}", write.stderr);
    let defs: Vec<_> = std::fs::read_to_string(ir.as_path())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter_map(|mut record| record.get_mut("def").map(serde_json::Value::take))
        .collect();
    for (owner, caller, line) in [("Queue", "queued", 3), ("Batch", "batched", 4)] {
        let name = format!("{owner}::size");
        let methods: Vec<_> = defs.iter().filter(|d| d["name"] == name).collect();
        assert_eq!(methods.len(), 1, "{name}");
        let method = methods[0];
        assert_eq!(method["file"], "queue/queue.cpp");
        assert_eq!(method["line"], line);
        let class = defs.iter().find(|d| d["name"] == owner).unwrap();
        assert_eq!(method["of"], class["symbol"]);
        let body = &defs.iter().find(|d| d["name"] == caller).unwrap()["body"];
        let call = &body["children"][0]["children"][0];
        assert_eq!(call["kind"], "call");
        assert_eq!(call["children"][0]["symbol"], method["symbol"]);
    }
}

#[test]
fn cpp_module_cycles_require_item_references() {
    let root = workspace("cpp", None, "cpp-cycle");
    let api = root.join("app/api.hpp");
    std::fs::write(
        &api,
        "#pragma once\n#include \"../queue/queue.hpp\"\nint capacity(int n);\n",
    )
    .unwrap();
    let header = root.join("queue/queue.hpp");
    let queue = std::fs::read_to_string(&header).unwrap();
    std::fs::write(header, format!("{queue}\n#include \"../app/api.hpp\"\n")).unwrap();
    std::fs::write(
        root.join("app/capacity.cpp"),
        "#include \"api.hpp\"\nint capacity(int n) { Queue q; return n > 0 ? q.size() : 0; }\n",
    )
    .unwrap();
    let flags = ["--lang", "cpp"];
    let cycles = || {
        configured_keys(&root, &flags)
            .into_iter()
            .filter_map(|key| key.split_once(' ').map(|(lint, _)| lint.to_owned()))
            .filter(|lint| matches!(lint.as_str(), "module-cycle" | "tangle"))
            .collect::<Vec<_>>()
    };
    assert!(cycles().is_empty(), "mutual includes alone create no cycle");
    let implementation = root.join("queue/queue.cpp");
    let source = std::fs::read_to_string(&implementation).unwrap();
    std::fs::write(
        implementation,
        source.replace("return 1;", "return capacity(0);"),
    )
    .unwrap();
    assert_eq!(cycles(), ["module-cycle", "tangle"]);
}
