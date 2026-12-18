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
    println!(
        "cargo:warning=Failed to run the TypeScript compiler ({}). Install it with `npm i -g typescript`.",
        last_err.unwrap_or_default()
    );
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
