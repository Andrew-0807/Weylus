use std::path::Path;
use std::process::Command;

/// Compile `ts/lib.ts` to `www/static/lib.js`.
///
/// Invoked directly rather than through `bash -c tsc`: a Bash dependency in the build is exactly
/// what O3 removed, and on Windows the bare `bash` name resolves to the disabled WSL stub anyway.
/// `.cmd` is required because npm installs shims, not real executables, and `Command` will not
/// find a bare `tsc` on Windows.
fn compile_typescript() {
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "windows") {
        &[("tsc.cmd", &[]), ("npx.cmd", &["tsc"])]
    } else {
        &[("tsc", &[]), ("npx", &["tsc"])]
    };

    let mut last_err = None;
    for (program, args) in candidates {
        match Command::new(program).args(*args).status() {
            Ok(status) if status.success() => return,
            // npx without typescript installed fails too; that is "no compiler", not a TS error.
            Ok(_) if *program != candidates[0].0 && Path::new("www/static/lib.js").exists() => {
                last_err = Some(format!("{program} could not run tsc"));
                break;
            }
            Ok(status) => {
                match status.code() {
                    Some(code) => println!("cargo:warning={program} failed with exitcode: {code}"),
                    None => println!("cargo:warning={program} terminated by signal."),
                };
                std::process::exit(2);
            }
            // Not installed: try the next launcher before giving up.
            Err(err) => last_err = Some(format!("{program}: {err}")),
        }
    }
    let msg = format!(
        "TypeScript compiler not available ({}). Install it with `npm i -g typescript`.",
        last_err.unwrap_or_default()
    );
    // A fresh clone has the committed lib.js; building with it beats failing the whole build.
    if Path::new("www/static/lib.js").exists() {
        println!("cargo:warning={msg} Using the committed www/static/lib.js, which may be stale.");
        return;
    }
    println!("cargo:warning={msg}");
    std::process::exit(1);
}

fn main() {
    println!("cargo:rerun-if-changed=ts/lib.ts");

    let js_needs_update = || -> Result<bool, Box<dyn std::error::Error>> {
        Ok(Path::new("ts/lib.ts").metadata()?.modified()?
            > Path::new("www/static/lib.js").metadata()?.modified()?)
    }()
    .unwrap_or(true);

    if js_needs_update {
        compile_typescript();
    }
}
