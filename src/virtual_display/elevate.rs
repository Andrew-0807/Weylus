//! Per-operation elevation through Windows PowerShell and `-Verb RunAs`.
//!
//! The elevated process never runs a file it has not verified. Weylus writes the script to an
//! unpredictable name, and the elevated side runs a short `-EncodedCommand` bootstrap that reads
//! the file bytes once, compares their SHA-256 with the hash embedded in the bootstrap, and runs
//! a scriptblock built from those same bytes. The transcript goes to a log that the elevated
//! side opens exclusively and refuses when the path is a reparse point.

use sha2::{Digest, Sha256};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::Path;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// ERROR_CANCELLED: the user declined the UAC prompt.
pub const CANCELLED_CODE: i32 = 1223;
const BOM: &[u8] = b"\xEF\xBB\xBF";

/// Result of one elevated run. `code` is the elevated exit code (or the launcher's).
pub struct Elevated {
    pub code: Option<i32>,
    pub output: String,
}

/// Quotes a PowerShell literal. PowerShell also treats the curly quotes as delimiters.
pub fn ps_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for c in value.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Wraps `body` so it runs with all output written to `log` and exits with the `$script:code`
/// it sets. The log must open exclusively and must not be a reparse point, else nothing runs.
pub fn wrapper(body: &str, log: &Path) -> String {
    let log = ps_quote(&log.display().to_string());
    format!(
        "$ErrorActionPreference='Continue'\n$script:code = 1\n\
         try {{ $fs = [IO.File]::Open({log}, 'Open', 'Write', 'None') }} catch {{ exit 1 }}\n\
         if (([IO.File]::GetAttributes({log}) -band [IO.FileAttributes]::ReparsePoint) -ne 0) {{ exit 1 }}\n\
         $w = New-Object IO.StreamWriter($fs, (New-Object Text.UTF8Encoding $false))\n\
         & {{\ntry {{\n{body}\n}} catch {{ Write-Output \"ERROR: $($_.Exception.Message)\"; $script:code = 1 }}\n}} *>&1 | Out-String -Stream | ForEach-Object {{ $w.WriteLine($_); $w.Flush() }}\n\
         $w.Dispose()\nexit $script:code\n"
    )
}

/// The inline program the elevated process runs. It exits 1 without running anything when the
/// file at `ps1` no longer has the expected hash.
fn bootstrap(ps1: &Path, sha256: &str) -> String {
    format!(
        "$ErrorActionPreference='Stop'\n$b=[IO.File]::ReadAllBytes({})\n\
         $h=([Security.Cryptography.SHA256]::Create().ComputeHash($b)|ForEach-Object{{$_.ToString('x2')}}) -join ''\n\
         if($h -ne '{sha256}'){{exit 1}}\n\
         & ([scriptblock]::Create([Text.Encoding]::UTF8.GetString($b,3,$b.Length-3)))\n",
        ps_quote(&ps1.display().to_string())
    )
}

/// The non-elevated launcher. It encodes `bootstrap` for `-EncodedCommand`, so no path reaches
/// the elevated command line unquoted. A declined UAC prompt makes `Start-Process` throw, which
/// maps to [`CANCELLED_CODE`].
fn launcher(bootstrap: &str) -> String {
    format!(
        "$ErrorActionPreference='Stop'; try {{ $e = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes({})); $p = Start-Process powershell -ArgumentList ('-NoProfile -ExecutionPolicy Bypass -EncodedCommand ' + $e) -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode }} catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit {CANCELLED_CODE} }}",
        ps_quote(bootstrap)
    )
}

/// Decodes the transcript. UTF-8 is what [`wrapper`] writes, and UTF-16LE is accepted too.
pub fn decode_log(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let (pairs, _) = rest.as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes.strip_prefix(BOM).unwrap_or(bytes)).into_owned()
}

fn create_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("failed to write elevation script: {e}"))
}

/// Runs PowerShell `body` elevated (UAC prompt). `body` sets `$script:code` to choose the exit
/// code. The BOM keeps Windows PowerShell 5.1 from reading non-ASCII paths as ANSI.
pub fn run(body: &str) -> Result<Elevated, String> {
    let dir = std::env::temp_dir();
    let id = format!("{:032x}", rand::random::<u128>());
    let ps1 = dir.join(format!("weylus-elev-{id}.ps1"));
    let log = dir.join(format!("weylus-elev-{id}.log"));
    let script = [BOM, wrapper(body, &log).as_bytes()].concat();
    let staged = create_new(&ps1, &script).and_then(|_| create_new(&log, b""));
    let out = staged.and_then(|_| {
        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &launcher(&bootstrap(&ps1, &sha256_hex(&script))),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("failed to launch elevated helper: {e}"))
    });
    let text = std::fs::read(&log)
        .map(|b| decode_log(&b))
        .unwrap_or_default();
    let _ = std::fs::remove_file(&ps1);
    let _ = std::fs::remove_file(&log);
    let out = out?;
    let output = if text.trim().is_empty() {
        String::from_utf8_lossy(&out.stderr).trim().to_string()
    } else {
        text
    };
    Ok(Elevated {
        code: out.status.code(),
        output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn bootstrap_embeds_the_hash_and_quotes_the_path() {
        let b = bootstrap(Path::new(r"C:\Users\O'Neil Ünï\t.ps1"), "abc123");
        assert!(b.contains(r"ReadAllBytes('C:\Users\O''Neil Ünï\t.ps1')"));
        assert!(b.contains("-ne 'abc123'){exit 1}"));
        assert!(b.find("exit 1").unwrap() < b.find("scriptblock").unwrap());
    }

    #[test]
    fn launcher_encodes_the_bootstrap_and_maps_a_declined_prompt() {
        let l = launcher("it's");
        assert!(l.contains("GetBytes('it''s')"));
        assert!(l.contains("-EncodedCommand ' + $e) -Verb RunAs"));
        assert!(!l.contains("-File"));
        assert!(l.contains("exit 1223"));
    }

    #[test]
    fn wrapper_refuses_a_reparse_point_log_before_running_the_body() {
        let w = wrapper("BODY", Path::new(r"C:\t m\x.log"));
        assert!(w.find("ReparsePoint").unwrap() < w.find("BODY").unwrap());
        assert!(w.contains("'Open', 'Write', 'None'"));
    }

    #[test]
    fn transcript_decodes_utf16_and_utf8() {
        assert_eq!(decode_log(&[0xFF, 0xFE, b'h', 0, b'i', 0]), "hi");
        assert_eq!(decode_log(b"\xEF\xBB\xBFhi"), "hi");
        assert_eq!(decode_log(b"hi"), "hi");
    }

    /// Runs the real bootstrap non-elevated against temp scripts (spaced and non-ASCII paths).
    fn run_bootstrap(ps1: &Path, hash: &str) -> std::process::Output {
        let b = bootstrap(ps1, hash);
        let b = format!("{b}\n");
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &b])
            .output()
            .unwrap()
    }

    #[test]
    fn bootstrap_runs_only_the_hashed_bytes_and_propagates_the_exit_code() {
        let dir = std::env::temp_dir().join(format!("weylus elev tést {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ps1 = dir.join("ünï script.ps1");
        let marker = dir.join("ran.txt");
        let body = format!(
            "Set-Content -LiteralPath {} 'ünï'\nexit 7\n",
            ps_quote(&marker.display().to_string())
        );
        let bytes = [BOM, body.as_bytes()].concat();
        std::fs::write(&ps1, &bytes).unwrap();

        let ok = run_bootstrap(&ps1, &sha256_hex(&bytes));
        assert_eq!(ok.status.code(), Some(7), "{ok:?}");
        assert!(marker.exists());
        std::fs::remove_file(&marker).unwrap();

        let tampered = [BOM, b"Set-Content -LiteralPath x y\nexit 0\n"].concat();
        std::fs::write(&ps1, tampered).unwrap();
        let bad = run_bootstrap(&ps1, &sha256_hex(&bytes));
        assert_eq!(bad.status.code(), Some(1), "{bad:?}");
        assert!(!marker.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrapper_logs_output_and_refuses_a_symlinked_log() {
        let dir = std::env::temp_dir().join(format!("weylus wrap ü {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let run_wrapped = |log: &Path| {
            let bytes = [
                BOM,
                wrapper(
                    "Write-Output 'hé'
$script:code = 5",
                    log,
                )
                .as_bytes(),
            ]
            .concat();
            let ps1 = dir.join("w.ps1");
            std::fs::write(&ps1, &bytes).unwrap();
            run_bootstrap(&ps1, &sha256_hex(&bytes))
        };
        let log = dir.join("a.log");
        std::fs::write(&log, b"").unwrap();
        assert_eq!(run_wrapped(&log).status.code(), Some(5));
        assert_eq!(decode_log(&std::fs::read(&log).unwrap()).trim(), "hé");

        let target = dir.join("target.txt");
        let link = dir.join("b.log");
        std::fs::write(&target, b"keep").unwrap();
        if std::os::windows::fs::symlink_file(&target, &link).is_ok() {
            assert_eq!(run_wrapped(&link).status.code(), Some(1));
            assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
