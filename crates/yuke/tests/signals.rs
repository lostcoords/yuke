//! The end of `yuke` at a termination signal.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn one_signal_during_a_plugin_load_that_hangs_ends_a_print_run_with_128_plus_its_number() {
    let root = yuke_testing::folder("command", "signal_during_load");
    let plugin = root.join("config/yuke/stuck");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.json"),
        r#"{ "name": "stuck", "extensions": { "sh.yuke": { "server": "./server.ts" } } }"#,
    )
    .unwrap();
    let loading = root.join("loading");
    std::fs::write(
        plugin.join("server.ts"),
        format!(
            "import {{ writeTextFile }} from 'yuke:fs';
             export async function apply() {{
               await writeTextFile('{}', '');
               await new Promise(() => {{}});
             }}",
            loading.display()
        ),
    )
    .unwrap();
    std::fs::write(root.join("config/yuke/config.json"), r#"{ "plugins": ["./stuck"] }"#).unwrap();
    let mut yuke = Command::new(env!("CARGO_BIN_EXE_yuke"))
        .args(["-p", "hi", "--json"])
        .env("HOME", &root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env_remove("YUKE_APPNAME")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut wait = |ends: &mut dyn FnMut(&mut std::process::Child) -> bool| {
        let start = Instant::now();
        while !ends(&mut yuke) {
            if start.elapsed() > Duration::from_secs(20) {
                yuke.kill().unwrap();
                panic!("the wait took 20 seconds");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };

    wait(&mut |_| loading.exists());
    wait(&mut |yuke| {
        let pid = yuke.id().to_string();
        Command::new("kill").args(["-TERM", &pid]).status().unwrap().success()
    });
    wait(&mut |yuke| yuke.try_wait().unwrap().is_some());

    let output = yuke.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(128 + 15));
    // The run made no session, so it has no report.
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
}
