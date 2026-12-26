use crate::{TOOL, configured_keys, keys, run, run_with, variant_keys, workspace, write};

#[test]
fn a_leaked_field_leaks_however_it_is_reached_and_not_once_the_type_does_the_work() {
    let run_queue = run(&workspace("field_leak", None, "field_leak"), &[]);
    assert_eq!(run_queue.code, Some(1));
    assert!(run_queue.stdout.contains(
        "error[field-leak]: `RunQueue::items` is known outside `RunQueue`: 4 places in 2 modules"
    ));
    // `backlog` and `drained` only read `head`.
    assert!(run_queue.stdout.contains(
        "    runqueue::queue::ring::RunQueue\n\
         \x20     items ◀━┳━ 2  runqueue::sched::policy\n\
         \x20             ┗━ 2  runqueue::sched::report\n\
         \x20     also known outside: head\n\
         \x20     kept: limit\n"
    ));
    let leaked = [
        "field-leak runqueue::queue::ring::RunQueue::head",
        "field-leak runqueue::queue::ring::RunQueue::items",
    ];
    // `reexported_paths` reaches the type through `pub use self::queue as q`
    // and `pub use self::queue::RunQueue as Ready`, so an import that goes
    // through a re-export still gives the receiver its type.
    for variant in [
        "getters",
        "let_getters",
        "pasted",
        "reexported_paths",
        "tuple_getter",
        "trait_getters",
    ] {
        assert_eq!(
            variant_keys("field_leak", Some(variant)),
            leaked,
            "{variant}"
        );
    }
    // A getter written for a trait hands out its type's field like one
    // written in the type's own `impl`, and the note names the impl.
    let trait_getters = run(
        &workspace("field_leak", Some("trait_getters"), "field_leak_trait"),
        &[],
    );
    assert!(trait_getters.stdout.contains(
        "= note: src/sched/policy.rs:7:1: `runqueue::sched::policy::admit`, \
         through `<RunQueue as View>::items_mut`"
    ));
    // `all_pub` has no private field that syntax-only analysis can prove is
    // kept (preventing false positives on all-`pub` DTOs); the rest either move
    // work into the type, forward through a field, only read a value, or reach
    // the fields only through a trait bound, which names no type.
    for variant in [
        "all_pub",
        "real",
        "passed_on",
        "read",
        "lent_read",
        "trait_bound",
    ] {
        assert_eq!(
            variant_keys("field_leak", Some(variant)),
            Vec::<String>::new(),
            "{variant}"
        );
    }
}

#[test]
fn lending_getter_bound_to_a_local_and_field_forwarding_to_getter_still_leak() {
    let workspace = workspace("field_leak", Some("getters"), "let-bind-getter");
    let ring = workspace.join("src/queue/ring.rs");
    std::fs::write(
        &ring,
        "pub struct Task(pub u32);\n\
         pub struct RunQueue {\n\
             items: Vec<Task>,\n\
             bytes: Vec<u8>,\n\
             tag: &'static str,\n\
             limit: usize,\n\
         }\n\
         impl RunQueue {\n\
             pub fn new(limit: usize) -> Self {\n\
                 Self { items: Vec::new(), bytes: Vec::new(), tag: \"\", limit }\n\
             }\n\
             pub fn full(&self) -> bool { self.items.len() >= self.limit }\n\
             pub fn items(&self) -> &Vec<Task> { &self.items }\n\
             pub fn bytes(&self) -> &[u8] { &self.bytes }\n\
             pub fn tag(&self) -> &str { self.tag }\n\
         }\n",
    )
    .unwrap();
    let policy = workspace.join("src/sched/policy.rs");
    std::fs::write(
        &policy,
        "use crate::queue::RunQueue;\n\
         pub fn peek(queue: &RunQueue) {\n\
             let _items = queue.items();\n\
             let _bytes = queue.bytes();\n\
             let _tag = queue.tag();\n\
         }\n",
    )
    .unwrap();
    let report = workspace.join("src/sched/report.rs");
    std::fs::write(
        &report,
        "use crate::queue::RunQueue;\npub fn ok(_: &RunQueue) {}\n",
    )
    .unwrap();
    // `&Vec<Task>` leaks; plain-data `&[u8]` (on `Vec<u8>`) and `Copy` `&str` field do not.
    assert_eq!(
        keys(&workspace),
        ["field-leak runqueue::queue::ring::RunQueue::items"]
    );

    // A forwarder delegating `self.inner.items()` to an accessor still leaks `inner`'s field,
    // and `Self::new()` return-type resolution catches leaks through `let q = Self::new(...)`.
    std::fs::write(
        &ring,
        "pub struct Task(pub u32);\n\
         pub struct Inner { pub(crate) items: Vec<Task>, limit: usize }\n\
         impl Inner {\n\
             pub fn new(limit: usize) -> Self { Self { items: Vec::new(), limit } }\n\
             pub fn full(&self) -> bool { self.items.len() >= self.limit }\n\
             pub fn items(&self) -> &Vec<Task> { &self.items }\n\
         }\n\
         pub struct RunQueue { inner: Inner, tag: usize }\n\
         impl RunQueue {\n\
             pub fn new(limit: usize) -> Self { Self { inner: Inner::new(limit), tag: 0 } }\n\
             pub fn full(&self) -> bool { self.tag == 0 && self.inner.full() }\n\
             pub fn items(&self) -> &Vec<Task> { self.inner.items() }\n\
         }\n",
    )
    .unwrap();
    assert_eq!(
        keys(&workspace),
        ["field-leak runqueue::queue::ring::Inner::items"]
    );
}

#[test]
fn a_module_cycle_stays_one_through_a_re_export_or_a_relay_until_code_moves_where_it_is_used() {
    let net = run(&workspace("module_cycle", None, "module_cycle"), &[]);
    assert_eq!(net.code, Some(1));
    assert!(
        net.stdout
            .contains("error[module-cycle]: 2 modules in `net` use each other in a circle")
    );
    assert!(!net.stdout.contains("error[tangle]"));
    // Things in a chain: moving `BACKLOG_MOST` to its one user breaks it.
    assert!(net.stdout.contains(
        "    ┌─▶ kinds\n\
         \x20   │     ┃ kinds.rs:10  Stream::new uses BACKLOG_MOST\n\
         \x20   │     ▼\n\
         \x20   │   socket\n\
         \x20   │     │ socket.rs:5  listen uses Stream::{self, new}\n\
         \x20   └─────┘\n"
    ));
    assert_eq!(
        variant_keys("module_cycle", Some("reexported")),
        ["module-cycle net::kinds,net::socket"]
    );
    assert_eq!(
        variant_keys("module_cycle", Some("relayed")),
        ["module-cycle net::kinds,net::limits,net::socket"]
    );
    assert_eq!(
        variant_keys("module_cycle", Some("moved")),
        Vec::<String>::new()
    );
}

#[test]
fn a_module_built_only_for_tests_is_test_code_whatever_its_name() {
    // `kinds` declares `#[cfg(test)] mod harness;`, whose `fixtures` call
    // `socket`, and `#[cfg(all(test, not(miri)))] mod probe { .. }`, which
    // does too. Test code makes no circle with `socket`.
    let workspace = workspace("module_cycle", Some("for_tests"), "module_cycle-for_tests");
    assert_eq!(keys(&workspace), Vec::<String>::new());
    // Built for more than the tests, `harness` is code of `kinds` that uses `socket`.
    let kinds = workspace.join("src/kinds.rs");
    let text = std::fs::read_to_string(&kinds).unwrap();
    std::fs::write(
        &kinds,
        text.replace("#[cfg(test)]", "#[cfg(any(test, miri))]"),
    )
    .unwrap();
    assert_eq!(
        keys(&workspace),
        ["module-cycle net::kinds,net::socket"],
        "#[cfg(any(test, miri))]"
    );

    // Removing `#[cfg(all(test, not(miri)))]` leaves `#[test]` on `listens`, which
    // is still a test function; removing `#[test]` too turns it into production code.
    let uncfg = text.replace("#[cfg(all(test, not(miri)))]", "");
    std::fs::write(&kinds, &uncfg).unwrap();
    assert_eq!(keys(&workspace), Vec::<String>::new());
    std::fs::write(&kinds, uncfg.replace("#[test]", "")).unwrap();
    assert_eq!(
        keys(&workspace),
        ["module-cycle net::kinds,net::socket"],
        "unattributed probe::listens"
    );

    // An example builds a module at the same path for itself: the module is
    // not test code, the library's code in it included.
    std::fs::write(&kinds, &text).unwrap();
    let demo = workspace.join("examples/demo");
    std::fs::create_dir_all(demo.join("kinds")).unwrap();
    std::fs::write(
        demo.join("main.rs"),
        "mod kinds;\nfn main() {\n    kinds::harness::run();\n}\n",
    )
    .unwrap();
    std::fs::write(demo.join("kinds.rs"), "pub mod harness;\n").unwrap();
    std::fs::write(demo.join("kinds/harness.rs"), "pub fn run() {}\n").unwrap();
    assert_eq!(keys(&workspace), ["module-cycle net::kinds,net::socket"]);
}

#[test]
fn a_tangle_stays_one_however_it_is_laid_out_until_it_is_one_module_or_untied() {
    let tasks_and_timers = "tangle boot::kernel::tasks::Tasks,boot::kernel::timers::Timers";
    let cycle = "module-cycle boot::kernel::tasks,boot::kernel::timers";
    let boot = run(&workspace("tangle", None, "tangle"), &[]);
    assert!(
        boot.stdout
            .contains("error[tangle]: 2 things know each other in a circle, across 2 modules")
    );
    assert!(boot.stdout.contains(
        "    ┌─▶ boot::kernel::tasks::Tasks\n\
         \x20   │     ┃ tasks.rs:17   Tasks::spawn uses Timers::{self, arm}\n\
         \x20   │     ▼\n\
         \x20   │   boot::kernel::timers::Timers\n\
         \x20   │     │ timers.rs:16  Timers::fire uses Tasks::{self, wake}\n\
         \x20   └─────┘\n"
    ));
    assert!(
        boot.stdout.contains(
            "error[module-cycle]: 2 modules in `boot::kernel` use each other in a circle"
        )
    );
    // Moving an `impl` block or lifting a type into the parent's file puts the
    // modules in order, and leaves the tangle.
    assert_eq!(
        variant_keys("tangle", Some("impl_moved")),
        [tasks_and_timers]
    );
    assert_eq!(
        variant_keys("tangle", Some("lifted")),
        ["tangle boot::kernel::Tasks,boot::kernel::timers::Timers"]
    );
    // The figure's fix: `Tasks` stays lifted, and `tick` unties it from `Timers`.
    for variant in ["merged", "real", "lifted_untied"] {
        assert_eq!(
            variant_keys("tangle", Some(variant)),
            Vec::<String>::new(),
            "{variant}"
        );
    }

    let ring = workspace("tangle", Some("ring"), "tangle-ring");
    let result = run(&ring, &[]);
    assert!(
        result
            .stdout
            .contains("error[tangle]: 8 things know each other in a circle, all in `boot::ring`")
    );
    let ring_key = "tangle boot::ring::A,boot::ring::B,boot::ring::C,boot::ring::D,\
                    boot::ring::E,boot::ring::F,boot::ring::G,boot::ring::H";
    assert_eq!(keys(&ring), [cycle, tasks_and_timers, ring_key]);
}

#[test]
fn a_shallow_module_stays_shallow_however_it_is_dressed_until_it_does_more_with_less() {
    let store = run(&workspace("shallow", None, "shallow"), &[]);
    assert!(store.stdout.contains(
        "error[shallow-module]: `inventory::store` is shallow: it shows 9 of its 15 functions"
    ));
    assert!(store.stdout.contains(
        "= note: `Store` shows 9 functions: Store::contains, Store::get, Store::insert, \
         Store::is_full, Store::largest, Store::new, Store::remove, +2 more"
    ));
    assert!(store.stdout.contains(
        "                  7\n\
         \x20   shows  ███████│██ 9\n\
         \x20   hides  ██████ │ 6\n\
         \x20   Store  ███████│██ 9\n"
    ));
    let shallow = ["shallow-module inventory::store"];
    // Some or all of its methods made free functions that use the store:
    // they are still the store's functions.
    for variant in [
        "padded",
        "impls_moved",
        "pub_field",
        "private_modules",
        "some_free_functions",
        "free_functions",
    ] {
        assert_eq!(variant_keys("shallow", Some(variant)), shallow, "{variant}");
    }
    // `is_full` names the store only in its signature.
    let free = run(
        &workspace("shallow", Some("free_functions"), "shallow-free"),
        &[],
    );
    assert!(free.stdout.contains(
        "= note: `Store` shows 9 functions: Store::new, contains, get, insert, is_full, \
         largest, remove, +2 more"
    ));
    assert_eq!(variant_keys("shallow", Some("deep")), Vec::<String>::new());
}

#[test]
fn small_types_that_each_show_a_few_functions_are_not_shallow_however_many_they_show_in_all() {
    let stats = run(&workspace("small_types", None, "small_types"), &[]);
    assert!(stats.stdout.contains(&format!("{TOOL}: ok")));
    assert_eq!(stats.code, Some(0));
}

#[test]
fn across_crates_a_field_leaks_and_test_code_is_left_out() {
    let workspace = workspace("two_crates", None, "two_crates");
    assert_eq!(run(&workspace, &[]).code, Some(0));

    let lib = workspace.join("crates/lib/src/lib.rs");
    let vault = "\npub struct Plain { pub x: u32, pub y: u32 }\n\
                 pub struct Vault { secret: u32, pub leaked: u32 }\n\
                 impl Vault {\n    pub fn new() -> Self { Self { secret: 1, leaked: 2 } }\n    \
                 pub fn next(&self) -> u32 { self.secret + 1 }\n}\n\
                 #[cfg(test)]\nmod tests {\n    #[test]\n    fn peeks() { let _ = super::Vault::new().leaked; }\n}\n";
    std::fs::write(&lib, std::fs::read_to_string(&lib).unwrap() + vault).unwrap();
    let it = workspace.join("app/tests/it.rs");
    let peeks = "\n#[test]\nfn peeks() {\n    let _ = lib::Vault::new().leaked;\n}\n";
    std::fs::write(&it, std::fs::read_to_string(&it).unwrap() + peeks).unwrap();

    let main = workspace.join("app/src/main.rs");
    let original = std::fs::read_to_string(&main).unwrap();
    let plain = format!("{original}\nfn bump_plain(p: &mut lib::Plain) {{ p.x += 1; }}\n");
    std::fs::write(&main, plain).unwrap();
    assert_eq!(keys(&workspace), Vec::<String>::new());
    let read = format!("{original}\nfn read_vault(v: &lib::Vault) -> u32 {{ v.leaked }}\n");
    std::fs::write(&main, read).unwrap();
    assert_eq!(keys(&workspace), Vec::<String>::new());

    let leak = format!("{original}\nfn bump_vault(v: &mut lib::Vault) {{ v.leaked += 1; }}\n");
    std::fs::write(&main, leak).unwrap();
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(result.stdout.contains(
        "error[field-leak]: `Vault::leaked` is known outside `Vault`: 1 place in 1 module"
    ));
    assert_eq!(keys(&workspace), ["field-leak lib::Vault::leaked"]);
}

#[test]
fn integration_test_submodules_named_after_a_library_module_do_not_make_it_shallow() {
    let workspace = workspace("clean", None, "test_target_same_name");
    let lib = workspace.join("src/lib.rs");
    std::fs::write(
        &lib,
        "pub mod queue;\npub fn run() -> u32 {\n    \
         queue::f1() + queue::f2() + queue::f3() + queue::f4() \
         + queue::f5() + queue::f6() + queue::f7() + queue::f8()\n}\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/queue.rs"),
        "pub fn f1() -> u32 { 1 }\npub fn f2() -> u32 { 2 }\n\
         pub fn f3() -> u32 { 3 }\npub fn f4() -> u32 { 4 }\n\
         pub fn f5() -> u32 { 5 }\npub fn f6() -> u32 { 6 }\n\
         pub fn f7() -> u32 { 7 }\npub fn f8() -> u32 { 8 }\n",
    )
    .unwrap();
    // Leaf module `src/queue.rs` is not judged by `shallow-module`.
    assert_eq!(keys(&workspace), Vec::<String>::new());

    // An integration test target declaring `mod queue;` with child module `part`
    // and an inline `mod helper` must not turn `src/queue.rs` into a parent
    // module judged by `shallow-module`, while layout checks still see test files.
    std::fs::create_dir_all(workspace.join("tests/queue")).unwrap();
    std::fs::write(workspace.join("tests/main.rs"), "mod queue;\n").unwrap();
    std::fs::write(
        workspace.join("tests/queue/mod.rs"),
        "mod part;\nmod helper {\n    pub fn expected() -> u32 { 36 }\n}\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("tests/queue/part.rs"),
        "#[test]\nfn runs() { assert_eq!(clean::run(), super::helper::expected()); }\n",
    )
    .unwrap();
    assert_eq!(keys(&workspace), Vec::<String>::new());

    // Layout checks still apply to files inside `tests/queue/`.
    let long = "#[test]\nfn runs() { assert_eq!(clean::run(), super::helper::expected()); }\n"
        .to_owned()
        + &"\n".repeat(2000);
    std::fs::write(workspace.join("tests/queue/part.rs"), long).unwrap();
    assert_eq!(keys(&workspace), ["long-file tests/queue/part.rs"]);
}

#[test]
fn a_binary_that_includes_another_binarys_root_changes_nothing_however_the_two_sort() {
    // `git-wt` sorts before `wt`, and `include!`s its root, `src/main.rs`.
    let wt = run(&workspace("included_root", None, "included_root"), &[]);
    assert_eq!(wt.code, Some(1));
    assert!(wt.stdout.contains(
        "error[field-leak]: `Args::verbose` is known outside `Args`: 1 place in 1 module\n\
         \x20 --> src/main.rs:5:1\n"
    ));
    let leaked = ["field-leak wt::cli::Args::verbose"];
    assert_eq!(variant_keys("included_root", None), leaked);
    assert_eq!(variant_keys("included_root", Some("renamed")), leaked);
}

#[test]
fn a_path_in_a_crate_root_reaches_its_own_private_imports() {
    // With an integration test, `src/lib.rs` is one of two crate roots.
    let workspace = workspace("clean", None, "private_import_of_its_own_root");
    write(&workspace, "tests/it.rs", "#[test]\nfn runs() {}\n");
    write(
        &workspace,
        "src/vault.rs",
        "pub struct Vault {\n    secret: u32,\n    pub leaked: u32,\n}\n\n\
         impl Vault {\n    pub fn next(&self) -> u32 {\n        self.secret + 1\n    }\n}\n",
    );
    write(
        &workspace,
        "src/lib.rs",
        "mod vault;\nuse crate::vault::Vault;\n\n\
         pub fn bump(vault: &mut crate::Vault) {\n    vault.leaked += 1;\n}\n",
    );
    assert_eq!(keys(&workspace), ["field-leak clean::vault::Vault::leaked"]);
}

#[test]
fn a_path_does_not_reach_a_private_import_of_another_crate_root() {
    // `src/main.rs` and `src/lib.rs` are two crates, so the binary's private
    // `use clean::second::Store` names nothing in the library. Read through
    // it, `make` would use `second` and close a circle with it.
    let workspace = workspace("clean", None, "private_import_of_another_root");
    write(
        &workspace,
        "src/main.rs",
        "use clean::second::Store;\n\nfn main() {\n    let _ = Store::new();\n}\n",
    );
    write(
        &workspace,
        "src/first.rs",
        "pub struct Store;\n\nimpl Store {\n    pub fn new() -> Self {\n        Store\n    }\n}\n",
    );
    write(
        &workspace,
        "src/second.rs",
        "pub struct Store(pub u32);\n\nimpl Store {\n    pub fn new() -> Self {\n        \
         Store(crate::make::seed())\n    }\n}\n",
    );
    let seed = "pub fn seed() -> u32 {\n    7\n}\n";

    // `crate::Store` is the library's re-export of `first::Store`.
    write(
        &workspace,
        "src/lib.rs",
        "pub mod first;\npub mod make;\npub mod second;\npub use crate::first::*;\n",
    );
    write(
        &workspace,
        "src/make.rs",
        &format!("{seed}\npub fn store() -> crate::Store {{\n    crate::Store::new()\n}}\n"),
    );
    assert_eq!(keys(&workspace), Vec::<String>::new());

    // `super::Store` is the library's private import of `first::Store`.
    write(
        &workspace,
        "src/lib.rs",
        "pub mod first;\npub mod make;\npub mod second;\nuse crate::first::*;\n",
    );
    write(
        &workspace,
        "src/make.rs",
        &format!("use super::Store;\n\n{seed}\npub fn store() -> Store {{\n    Store::new()\n}}\n"),
    );
    assert_eq!(keys(&workspace), Vec::<String>::new());
}

#[test]
fn a_file_included_inside_a_module_is_that_module() {
    let flags = run(&workspace("included_module", None, "included_module"), &[]);
    assert_eq!(flags.code, Some(1));
    assert!(flags.stdout.contains(
        "error[field-leak]: `Flags::names` is known outside `Flags`: 1 place in 1 module\n\
         \x20 --> build.rs:6:1\n"
    ));
    assert!(flags.stdout.contains("kept: target"));
    assert_eq!(
        variant_keys("included_module", None),
        ["field-leak flags::flags::Flags::names"]
    );
}

#[test]
fn a_target_features_or_rustflags_bring_in_the_code_behind_their_cfg() {
    let workspace = workspace("gated", None, "gated");
    let console = "module-cycle gated::console::handle,gated::console::modes";
    let export = "module-cycle gated::export::csv,gated::export::rows";
    let metrics = "module-cycle gated::metrics::counter,gated::metrics::sink";
    let host_has_console = cfg!(any(windows, target_arch = "aarch64"));
    let mut host_default = vec![metrics];
    let mut with_export = vec![export, metrics];
    let mut all_features = vec![export, metrics];
    let mut no_default_features = Vec::new();
    let mut export_only = vec![export];
    if host_has_console {
        host_default.push(console);
        with_export.push(console);
        all_features.push(console);
        no_default_features.push(console);
        export_only.push(console);
    }
    host_default.sort();
    with_export.sort();
    all_features.sort();
    export_only.sort();

    assert_eq!(keys(&workspace), host_default);
    assert_eq!(
        configured_keys(&workspace, &["--target", "x86_64-pc-windows-msvc"]),
        [console, metrics]
    );
    assert_eq!(
        configured_keys(&workspace, &["--features", "export"]),
        with_export
    );
    assert_eq!(
        configured_keys(&workspace, &["--all-features"]),
        all_features
    );
    assert_eq!(
        configured_keys(&workspace, &["--no-default-features"]),
        no_default_features
    );
    assert_eq!(
        configured_keys(&workspace, &["-F", "export", "--no-default-features"]),
        export_only
    );

    let rustflags = run_with(&workspace, &[("RUSTFLAGS", "--cfg rustflags_console")], &[]);
    assert_eq!(rustflags.code, Some(1));
    assert!(rustflags.stdout.contains("2 modules in `gated::console`"));
}

#[test]
fn a_field_named_in_a_destructuring_pattern_leaks_like_a_field_that_is_read() {
    let workspace = workspace("destructured_fields", None, "destructured-fields");
    assert_eq!(
        keys(&workspace),
        [
            "field-leak fx::q::Q::count",
            "field-leak fx::q::Q::flag",
            "field-leak fx::q::Q::inner",
            "field-leak fx::q::Q::items",
            "field-leak fx::q::Q::log",
            "field-leak fx::q::Q::tag",
        ]
    );
}

#[test]
fn a_field_reached_through_a_slice_or_an_array_leaks_like_one_reached_through_the_element() {
    let workspace = workspace("slice_receivers", None, "slice-receivers");
    assert_eq!(
        keys(&workspace),
        [
            "field-leak fx::q::Q::count",
            "field-leak fx::q::Q::inner",
            "field-leak fx::q::Q::items",
            "field-leak fx::q::Q::tag",
        ]
    );
}

#[test]
fn a_path_dependency_inside_the_workspace_is_a_member_unless_it_is_excluded() {
    let workspace = workspace("implicit_members", None, "implicit-members");
    assert_eq!(
        keys(&workspace),
        [
            "module-cycle deep::left,deep::right",
            "module-cycle inner::left,inner::right",
            "module-cycle shared::left,shared::right",
        ]
    );
}

#[test]
fn a_getter_that_hands_out_a_slice_of_a_field_is_an_accessor_not_a_user_of_it() {
    let workspace = workspace("slice_getters", None, "slice-getters");
    assert_eq!(keys(&workspace), ["field-leak fx::q::Q::tag"]);
}

#[test]
fn features_that_a_dependent_requests_enable_the_code_behind_them() {
    let workspace = workspace("requested_features", None, "requested_features");
    assert_eq!(
        keys(&workspace),
        ["module-cycle a::p,a::q", "module-cycle a::x,a::y",]
    );
}

#[test]
fn features_that_a_dependent_requests_for_another_target_stay_off() {
    let workspace = workspace(
        "requested_features",
        Some("target_tables"),
        "requested_features-target_tables",
    );
    assert_eq!(
        configured_keys(&workspace, &["--target", "x86_64-unknown-linux-gnu"]),
        ["module-cycle a::p,a::q"]
    );
    assert_eq!(
        configured_keys(&workspace, &["--target", "x86_64-pc-windows-msvc"]),
        ["module-cycle a::x,a::y"]
    );
}

#[test]
fn resolver_1_unifies_the_features_that_a_dependent_requests_for_every_target() {
    let workspace = workspace(
        "requested_features",
        Some("target_tables_resolver_1"),
        "requested_features-target_tables_resolver_1",
    );
    assert_eq!(
        configured_keys(&workspace, &["--target", "x86_64-unknown-linux-gnu"]),
        ["module-cycle a::p,a::q", "module-cycle a::x,a::y"]
    );
}

#[test]
fn features_requested_of_a_registry_crate_do_not_reach_a_member_of_the_same_name() {
    assert_eq!(
        variant_keys("requested_features", Some("registry_namesake")),
        Vec::<String>::new()
    );
}

#[test]
fn features_requested_of_a_crate_that_a_patch_points_at_a_member_reach_that_member() {
    assert_eq!(
        variant_keys("requested_features", Some("patched_namesake")),
        ["module-cycle a::p,a::q", "module-cycle a::x,a::y"]
    );
}

#[test]
fn a_feature_named_like_an_optional_dependency_that_dep_names_does_not_turn_it_on() {
    let workspace = workspace(
        "requested_features",
        Some("dep_prefix"),
        "requested_features-dep_prefix",
    );
    assert_eq!(keys(&workspace), Vec::<String>::new());
    assert_eq!(
        configured_keys(&workspace, &["--features", "internal"]),
        ["module-cycle a::x,a::y"]
    );
}

#[test]
fn a_path_dependency_for_another_target_is_a_member_all_the_same() {
    assert_eq!(
        variant_keys("implicit_members", Some("target_table")),
        [
            "module-cycle deep::left,deep::right",
            "module-cycle inner::left,inner::right",
            "module-cycle native::left,native::right",
            "module-cycle shared::left,shared::right",
        ]
    );
}
