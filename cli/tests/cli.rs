//! The `silt` binary (Interval handoff D3, D4): `print` writes plain Lua output,
//! and several files run in order in one VM.

use std::process::Command;

fn silt(args: &[&str]) -> (String, String, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_silt")).args(args).output().unwrap();
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
        out.status.code().unwrap_or(-1),
    )
}

fn files(sources: &[&str]) -> (tempdir::Dir, Vec<String>) {
    let dir = tempdir::Dir::new();
    let paths = sources
        .iter()
        .enumerate()
        .map(|(i, src)| {
            let p = dir.0.join(format!("f{i}.lua"));
            std::fs::write(&p, src).unwrap();
            p.to_string_lossy().into_owned()
        })
        .collect();
    (dir, paths)
}

/// A scratch directory under the target dir, removed on drop.
mod tempdir {
    pub struct Dir(pub std::path::PathBuf);
    impl Dir {
        pub fn new() -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static N: AtomicUsize = AtomicUsize::new(0);
            let p = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "cli-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[test]
fn print_writes_plain_lua_output() {
    let (_d, p) = files(&["print('hi', 1, 2.0, nil, true) print() print(1e21, 'a\\tb')"]);
    let (out, err, code) = silt(&[&p[0]]);
    assert_eq!(out, "hi\t1\t2.0\tnil\ttrue\n\n1e+21\ta\tb\n", "stderr: {err}");
    assert_eq!(code, 0);
}

#[test]
fn a_file_prints_nothing_of_its_own() {
    let (_d, p) = files(&["return 42"]);
    assert_eq!(silt(&[&p[0]]), (String::new(), String::new(), 0));
}

#[test]
fn files_share_one_vm_but_not_locals() {
    let (_d, p) = files(&[
        "count = 0 function bump() count = count + 1 return count end local secret = 5",
        "bump() bump() print(count, secret)",
        "print(bump())",
    ]);
    let (out, err, code) = silt(&[&p[0], &p[1], &p[2]]);
    assert_eq!(out, "2\tnil\n3\n", "stderr: {err}");
    assert_eq!(code, 0);
}

#[test]
fn an_error_names_its_file_and_stops_the_run() {
    let (_d, p) = files(&["print('a')", "local x = nil + 1", "print('never')"]);
    let (out, err, code) = silt(&[&p[0], &p[1], &p[2]]);
    assert_eq!(out, "a\n");
    assert!(err.contains("f1.lua") && err.contains("@1:"), "{err}");
    assert_eq!(code, 1);
}

#[test]
fn a_missing_file_is_an_error() {
    let (_, err, code) = silt(&["/nonexistent/x.lua"]);
    assert!(err.contains("cannot open"), "{err}");
    assert_eq!(code, 1);
}

#[test]
fn run_still_prints_its_result() {
    let (out, _, code) = silt(&["--run", "return 1 + 2"]);
    assert!(out.contains("3"), "{out}");
    assert_eq!(code, 0);
}
