//! The optional parts of kvik: a runtime serves the modules and the globals of a feature only when the build has it.

use kvik::{Options, Runtime};

#[tokio::test(flavor = "local")]
async fn each_feature_gives_its_modules_and_its_globals_only_in_a_build_with_it() {
    let folder = std::env::temp_dir().join(format!("kvik-features-{}", std::process::id()));
    let runtime = Runtime::new_with(Options {
        cache: Some(folder),
        ..Options::default()
    })
    .await
    .unwrap();

    for (name, built) in [
        ("kvik:fs", cfg!(feature = "fs")),
        ("kvik:net", cfg!(feature = "net")),
        ("kvik:process", cfg!(feature = "process")),
    ] {
        let imported = runtime.import(name).await;
        if built {
            assert!(imported.is_ok(), "{name}: {imported:?}");
        } else {
            let text = imported.unwrap_err().to_string();
            assert!(
                text.contains(&format!("no built-in module has the name '{name}'")),
                "{text}"
            );
        }
    }
    let globals = runtime
        .with(async |ctx: rquickjs::Ctx<'_>| {
            kvik::error::caught(
                &ctx,
                ctx.eval::<String, _>("[typeof fetch, typeof Headers, typeof URL].join(' ')"),
            )
        })
        .await
        .unwrap();
    let fetch = if cfg!(feature = "fetch") {
        "function"
    } else {
        "undefined"
    };
    assert_eq!(globals, format!("{fetch} {fetch} function"));
}
