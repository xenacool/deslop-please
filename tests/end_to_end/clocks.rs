use crate::{configured_keys, keys, run, workspace, write};

#[test]
fn a_test_that_waits_on_or_reads_the_real_clock_is_reported_in_every_language() {
    let workspace = workspace("mixed", None, "time-in-test");
    let before = keys(&workspace);
    // Rust: a test that sleeps and reads the clock. One that yields, two on
    // tokio's paused clock, one calling a `sleep` of its own, a benchmark,
    // and code that is not a test, are not reported.
    write(
        &workspace,
        "rs/tests/waits.rs",
        "use std::thread::{self, sleep};\n\
         use std::time::{Duration, Instant};\n\
         \n\
         #[test]\n\
         fn waits() {\n\
         \x20   let start = Instant::now();\n\
         \x20   thread::sleep(Duration::from_millis(10));\n\
         \x20   sleep(Duration::from_millis(10));\n\
         \x20   assert!(start.elapsed() >= Duration::from_millis(20));\n\
         }\n\
         \n\
         #[test]\n\
         fn yields() {\n\
         \x20   thread::sleep(Duration::ZERO);\n\
         }\n\
         \n\
         #[tokio::test(start_paused = true)]\n\
         async fn starts_paused() {\n\
         \x20   tokio::time::sleep(Duration::from_secs(60)).await;\n\
         }\n\
         \n\
         #[tokio::test]\n\
         async fn pauses() {\n\
         \x20   tokio::time::pause();\n\
         \x20   tokio::time::sleep(Duration::from_secs(60)).await;\n\
         }\n\
         \n\
         mod own {\n\
         \x20   fn sleep() {}\n\
         \n\
         \x20   #[test]\n\
         \x20   fn calls_its_own() {\n\
         \x20       sleep();\n\
         \x20   }\n\
         }\n",
    );
    write(
        &workspace,
        "rs/benches/timing.rs",
        "fn main() {\n    let start = std::time::Instant::now();\n    \
         println!(\"{:?}\", start.elapsed());\n}\n",
    );
    write(
        &workspace,
        "rs/src/lib.rs",
        "mod ring;\nmod use_it;\n\n\
         pub fn stamp() -> std::time::Instant {\n    std::time::Instant::now()\n}\n",
    );
    // Go: a sleep is reported; a timeout in a `select`, a fake clock and a
    // benchmark are not.
    write(
        &workspace,
        "gosvc/queue_test.go",
        "package gosvc\n\n\
         import (\n\t\"testing\"\n\t\"testing/synctest\"\n\t\"time\"\n)\n\n\
         func TestWaits(t *testing.T) {\n\
         \ttime.Sleep(10 * time.Millisecond)\n\
         \tselect {\n\tcase <-time.After(time.Second):\n\tdefault:\n\t}\n\
         }\n\n\
         func TestBubble(t *testing.T) {\n\
         \tsynctest.Test(t, func(t *testing.T) { time.Sleep(time.Hour) })\n\
         }\n\n\
         func BenchmarkPush(b *testing.B) {\n\
         \tstart := time.Now()\n\
         \tb.ReportMetric(float64(time.Since(start)), \"ns\")\n\
         }\n",
    );
    // Python: a read of the clock is reported; a wait of zero and a frozen
    // clock are not.
    write(
        &workspace,
        "pysvc/test_clock.py",
        "import asyncio\nfrom datetime import datetime\n\n\n\
         def test_reads():\n    assert datetime.now().year > 2000\n\n\n\
         async def test_yields():\n    await asyncio.sleep(0)\n",
    );
    write(
        &workspace,
        "pysvc/test_frozen.py",
        "import time\n\nfrom freezegun import freeze_time\n\n\n\
         @freeze_time(\"2020-01-01\")\n\
         def test_frozen():\n    assert time.time() > 0\n",
    );
    // TypeScript: a test written in no function is its file. A timer of
    // zero and fake timers are not reported.
    write(
        &workspace,
        "web/src/clock.test.ts",
        "test(\"waits\", async () => {\n  \
         await new Promise((done) => setTimeout(done, 10));\n  \
         expect(Date.now()).toBeGreaterThan(0);\n});\n",
    );
    write(
        &workspace,
        "web/src/yields.test.ts",
        "test(\"yields\", async () => {\n  \
         await new Promise((done) => setTimeout(done, 0));\n});\n",
    );
    write(
        &workspace,
        "web/src/fake.test.ts",
        "import { vi } from \"vitest\";\n\n\
         beforeEach(() => {\n  vi.useFakeTimers();\n});\n\n\
         test(\"fakes\", () => {\n  setTimeout(() => {}, 1000);\n  \
         vi.advanceTimersByTime(1000);\n});\n",
    );

    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(result.stdout.contains(
        "error[time-in-test]: `core::waits` uses the real clock: `std::thread::sleep`, \
         `std::time::Instant::now`\n\
         \x20 --> rs/tests/waits.rs:6:1\n\
         \x20 = note: rs/tests/waits.rs:6:1: `std::time::Instant::now`\n\
         \x20 = note: rs/tests/waits.rs:7:1: `std::thread::sleep`\n\
         \x20 = note: rs/tests/waits.rs:8:1: `std::thread::sleep`\n\
         \x20   core::waits\n\
         \x20     ┣━▶ 2  std::thread::sleep\n\
         \x20     ┗━▶ 1  std::time::Instant::now\n"
    ));
    let mut expected = before;
    expected.extend(
        [
            "time-in-test core::waits",
            "time-in-test example.com/mixed/gosvc/TestWaits",
            "time-in-test pysvc.test_clock.test_reads",
            "time-in-test web/src/clock.test.ts",
        ]
        .map(String::from),
    );
    assert_eq!(keys(&workspace), expected);
}

#[test]
fn a_typescript_fake_clock_stays_in_its_callback_or_setup_suite() {
    let workspace = workspace("typescript", None, "fake-clock-callback");
    write(
        &workspace,
        "src/fake-clock.test.ts",
        r#"import { beforeEach as setup, describe, test, vi } from 'vitest';
test('local fake timer', () => { vi.useFakeTimers(); setTimeout(() => {}, 20); }); test('real clock', () => { Date.now(); });
describe('fake timers for this suite', () => {
    setup(() => { vi.useFakeTimers(); });
    test('suite fake timer', () => { setTimeout(() => {}, 30); });
});
test('an independent timer', () => { setInterval(() => {}, 40); });
"#,
    );
    let run = run(&workspace, &["--json"]);
    let report: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
    let clocks: Vec<_> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|diagnostic| diagnostic["lint"] == "time-in-test")
        .collect();
    assert_eq!(clocks.len(), 1);
    assert_eq!(clocks[0]["file"], "src/fake-clock.test.ts");
    assert_eq!(
        clocks[0]["notes"],
        serde_json::json!([
            "src/fake-clock.test.ts:2:1: `Date.now`",
            "src/fake-clock.test.ts:7:1: `setInterval`",
        ])
    );
}

#[test]
fn a_typescript_clock_monkey_patch_is_not_a_clock_call() {
    let workspace = workspace("typescript", None, "clock-monkey-patch");
    write(
        &workspace,
        "src/mock-clock.test.ts",
        r#"function withSpoofedClock(fn: () => number): number {
    const originalNow = Date.now;
    Date.now = () => Number.NaN;
    try {
        return fn();
    } finally {
        Date.now = originalNow;
    }
}
export function runMocked(): number {
    return withSpoofedClock(() => 42);
}
"#,
    );
    write(
        &workspace,
        "src/live-clock.test.ts",
        "export function readLive(): number { return Date.now(); }\n",
    );
    let run = run(&workspace, &["--json"]);
    let report: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
    let clocks: Vec<_> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|diagnostic| diagnostic["lint"] == "time-in-test")
        .map(|diagnostic| diagnostic["file"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(clocks, vec!["src/live-clock.test.ts"]);
}

#[test]
fn cpp_time_in_test_recognizes_standard_clocks_in_test_files() {
    let root = workspace("cpp", None, "cpp-clocks");
    let source = r#"#include <chrono>
#include <thread>
void sample() { std::chrono::steady_clock::now(); }
void sample_in_lambda() { [] { std::chrono::steady_clock::now(); }(); }
void keep_callback() { auto clock = &std::chrono::steady_clock::now; }
void wait() { std::this_thread::sleep_for(std::chrono::milliseconds(5)); }
void yield_only() { std::this_thread::sleep_for(std::chrono::milliseconds(0)); }
"#;
    std::fs::write(root.join("app/sample.cpp"), source).unwrap();
    let clock_keys = || {
        configured_keys(&root, &["--lang", "cpp"])
            .into_iter()
            .filter(|key| key.starts_with("time-in-test "))
            .collect::<Vec<_>>()
    };
    assert!(clock_keys().is_empty());
    std::fs::rename(
        root.join("app/sample.cpp"),
        root.join("app/sample_test.cpp"),
    )
    .unwrap();
    // A clock passed on is a clock used, as in every other language.
    let keys = clock_keys();
    assert_eq!(keys.len(), 4, "{keys:?}");
    assert!(keys.iter().any(|key| key.ends_with("/sample")));
    assert!(keys.iter().any(|key| key.ends_with("/sample_in_lambda")));
    assert!(keys.iter().any(|key| key.ends_with("/keep_callback")));
    assert!(keys.iter().any(|key| key.ends_with("/wait")));
}
