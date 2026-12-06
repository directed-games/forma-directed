//! Camera flags (`--yaw`, `--pitch`, `--camera`, ...) on `forma render` and `forma eval --render`.
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const SCRIPT: &str = "a = box(1, 1, 1) | mat(\"red\", color=(1, 0, 0))\nb = sphere(0.6) | move(3, 0, 0) | mat(\"blue\", color=(0, 0, 1))\n";

fn run_forma(args: &[&str], stdin_data: &str) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_forma"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn forma binary");
    // On a usage error forma exits before it reads the script, and the write then meets a closed pipe.
    if let Err(e) = child.stdin.as_mut().expect("test setup").write_all(stdin_data.as_bytes()) {
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "{e}");
    }
    let out = child.wait_with_output().expect("test setup");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn tmp_png(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("forma_cam_{}_{tag}.png", std::process::id()))
}

/// Width and height from a PNG's IHDR chunk.
fn png_size(path: &PathBuf) -> (u32, u32) {
    let b = std::fs::read(path).expect("test setup");
    assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n", "not a PNG");
    (u32::from_be_bytes(b[16..20].try_into().expect("test setup")), u32::from_be_bytes(b[20..24].try_into().expect("test setup")))
}

#[test]
fn render_with_camera_flags_writes_one_view_at_the_requested_size() {
    let out = tmp_png("render");
    let (code, _, err) = run_forma(&["render", "--scene", "--yaw", "30", "--pitch", "20", "--camera", "persp", "--width", "200", "--height", "120", "--out", out.to_str().unwrap()], SCRIPT);
    assert_eq!(code, 0, "{err}");
    assert_eq!(png_size(&out), (200, 120));

    // --size sets both sides; the same flags give the same bytes.
    let (a, b) = (tmp_png("a"), tmp_png("b"));
    for p in [&a, &b] {
        let (code, _, err) = run_forma(&["eval", "--scene", "--yaw", "0", "--pitch", "0", "--size", "96", "--render", p.to_str().unwrap()], SCRIPT);
        assert_eq!(code, 0, "{err}");
    }
    assert_eq!(png_size(&a), (96, 96));
    assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());

    // A different angle gives a different picture.
    let c = tmp_png("c");
    let (code, _, err) = run_forma(&["eval", "--scene", "--yaw", "90", "--pitch", "0", "--size", "96", "--render", c.to_str().unwrap()], SCRIPT);
    assert_eq!(code, 0, "{err}");
    assert_ne!(std::fs::read(&a).unwrap(), std::fs::read(&c).unwrap());

    for p in [out, a, b, c] {
        let _ = std::fs::remove_file(p);
    }
}

#[test]
fn the_preview_sheet_is_unchanged_without_camera_flags() {
    let out = tmp_png("sheet");
    let (code, _, err) = run_forma(&["render", "--scene", "--size", "256", "--out", out.to_str().unwrap()], SCRIPT);
    assert_eq!(code, 0, "{err}");
    assert_eq!(png_size(&out), (256, 256));
    let _ = std::fs::remove_file(out);
}

#[test]
fn bad_camera_usage_exits_2() {
    let out = tmp_png("bad");
    let o = out.to_str().unwrap();
    for args in [
        vec!["render", "--yaw", "abc", "--out", o],
        vec!["render", "--yaw", "--out", o],
        vec!["render", "--camera", "fisheye", "--out", o],
        vec!["render", "--target", "1,2", "--out", o],
        vec!["render", "--yaw", "10", "--view", "front", "--out", o],
        vec!["render", "--yaw", "10", "--size", "99999", "--out", o],
        vec!["eval", "--yaw", "10"],
    ] {
        let (code, _, err) = run_forma(&args, SCRIPT);
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(err.starts_with("ERR: "), "{args:?}: {err}");
    }
    assert!(!out.exists(), "no file is written when the flags are rejected");
}
