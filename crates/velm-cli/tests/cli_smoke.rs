use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_velm-cli");
static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "velm_cli_{label}_{}_{}_{}",
            std::process::id(),
            nanos,
            seq
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self { path: dir }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .output()
        .expect("execute velm-cli")
}

fn assert_ok(args: &[&str]) -> String {
    let out = run_cli(args);
    assert!(
        out.status.success(),
        "expected success for {:?}, got {:?}\nstdout: {}\nstderr: {}",
        args,
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("valid utf8 stdout")
}

#[test]
fn version_and_help_flags() {
    assert_eq!(assert_ok(&["--version"]).trim(), "velm 0.1.0-dev (format v1)");
    assert_eq!(assert_ok(&["-V"]).trim(), "velm 0.1.0-dev (format v1)");

    let help = assert_ok(&["--help"]);
    assert!(help.contains("create <path>"));
    assert!(help.contains("merge <file_a> <file_b> -o <output>"));
    assert!(help.contains("--type null"));

    let no_args = assert_ok(&[]);
    assert!(no_args.contains("Usage:"));

    let bad = run_cli(&["bogus"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("unknown command"));
}

#[test]
fn create_set_all_types_del_show_and_inspect() {
    let tmp = TempDir::new("crud");
    let doc = tmp.file("note.velm");
    let doc_s = doc.to_str().unwrap();

    assert_ok(&["create", doc_s]);
    assert_eq!(assert_ok(&["show", doc_s]).trim(), "(empty)");

    let actor = "0102030405060708090a0b0c0d0e0f10";
    let h1 = assert_ok(&["set", doc_s, "title", "VELM Notes", "--actor", actor]);
    assert_eq!(h1.trim().len(), 64);

    assert_ok(&["set", doc_s, "count", "-42", "--type", "i64"]);
    assert_ok(&["set", doc_s, "active", "true", "--type", "bool"]);
    assert_ok(&["set", doc_s, "raw", "DEADBEEF", "--type", "hex"]);
    assert_ok(&["set", doc_s, "empty_a", "--type", "null"]);
    assert_ok(&["set", doc_s, "empty_b", "null", "--type", "null"]);
    assert_ok(&["set", doc_s, "temp", "remove-me"]);
    assert_ok(&["del", doc_s, "temp", "--actor", actor]);

    let expected_show = "\
active = true
count = -42
empty_a = null
empty_b = null
raw = 0xdeadbeef
title = \"VELM Notes\"
";
    assert_eq!(assert_ok(&["show", doc_s]), expected_show);

    let inspect = assert_ok(&["inspect", doc_s]);
    assert!(inspect.contains("format: v1"));
    assert!(inspect.contains("nodes: 8 (roots: 1, heads: 1)"));
    assert!(inspect.contains(h1.trim()));
    assert!(inspect.contains("lamport=1"));
    assert!(inspect.contains("lamport=8"));
    assert!(inspect.contains("actor=010203040506"));
}

#[test]
fn offline_fork_and_merge_is_byte_identical() {
    let tmp = TempDir::new("merge");
    let base = tmp.file("base.velm");
    let alice = tmp.file("alice.velm");
    let bob = tmp.file("bob.velm");
    let merged_ab = tmp.file("merged_ab.velm");
    let merged_ba = tmp.file("merged_ba.velm");

    let base_s = base.to_str().unwrap();
    let alice_s = alice.to_str().unwrap();
    let bob_s = bob.to_str().unwrap();
    let merged_ab_s = merged_ab.to_str().unwrap();
    let merged_ba_s = merged_ba.to_str().unwrap();

    let base_actor = "01010101010101010101010101010101";
    let alice_actor = "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
    let bob_actor = "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b";

    assert_ok(&["create", base_s]);
    assert_ok(&["set", base_s, "title", "Shared Spec", "--actor", base_actor]);
    assert_ok(&["set", base_s, "status", "draft", "--actor", base_actor]);
    assert_ok(&["set", base_s, "temp", "stale", "--actor", base_actor]);

    fs::copy(&base, &alice).unwrap();
    fs::copy(&base, &bob).unwrap();

    // Alice edits offline (lamport 4, 5, 6).
    assert_ok(&["set", alice_s, "status", "alice", "--actor", alice_actor]);
    assert_ok(&["del", alice_s, "temp", "--actor", alice_actor]);
    assert_ok(&["set", alice_s, "alice_note", "from alice", "--actor", alice_actor]);

    // Bob edits offline (lamport 4, 5). At lamport 4, Bob's actor_id > Alice's actor_id.
    assert_ok(&["set", bob_s, "status", "bob", "--actor", bob_actor]);
    assert_ok(&["set", bob_s, "bob_note", "from bob", "--actor", bob_actor]);

    let summary_ab = assert_ok(&["merge", alice_s, bob_s, "-o", merged_ab_s]);
    assert!(summary_ab.contains("8 nodes, 2 heads, 4 keys"));

    assert_ok(&["merge", bob_s, alice_s, "-o", merged_ba_s]);

    let bytes_ab = fs::read(&merged_ab).unwrap();
    let bytes_ba = fs::read(&merged_ba).unwrap();
    assert_eq!(bytes_ab, bytes_ba, "merged files must be byte-for-byte identical");

    let expected_show = "\
alice_note = \"from alice\"
bob_note = \"from bob\"
status = \"bob\"
title = \"Shared Spec\"
";
    assert_eq!(assert_ok(&["show", merged_ab_s]), expected_show);
    assert_eq!(assert_ok(&["show", merged_ba_s]), expected_show);
}

#[test]
fn error_handling_for_existing_create_corrupt_file_and_bad_args() {
    let tmp = TempDir::new("errors");
    let doc = tmp.file("doc.velm");
    let doc_s = doc.to_str().unwrap();

    assert_ok(&["create", doc_s]);

    // create must refuse to overwrite an existing file.
    let dup = run_cli(&["create", doc_s]);
    assert!(!dup.status.success());
    assert!(String::from_utf8_lossy(&dup.stderr).contains("already exists"));

    // Invalid option values.
    let bad_actor = run_cli(&["set", doc_s, "k", "v", "--actor", "abcd"]);
    assert!(!bad_actor.status.success());
    assert!(String::from_utf8_lossy(&bad_actor.stderr).contains("32 hex"));

    let bad_hex = run_cli(&["set", doc_s, "k", "abc", "--type", "hex"]);
    assert!(!bad_hex.status.success());
    assert!(String::from_utf8_lossy(&bad_hex.stderr).contains("even length"));

    let bad_bool = run_cli(&["set", doc_s, "k", "yes", "--type", "bool"]);
    assert!(!bad_bool.status.success());
    assert!(String::from_utf8_lossy(&bad_bool.stderr).contains("invalid bool"));

    let bad_i64 = run_cli(&["set", doc_s, "k", "nope", "--type", "i64"]);
    assert!(!bad_i64.status.success());
    assert!(String::from_utf8_lossy(&bad_i64.stderr).contains("invalid i64"));

    let missing_out = run_cli(&["merge", doc_s, doc_s]);
    assert!(!missing_out.status.success());
    assert!(String::from_utf8_lossy(&missing_out.stderr).contains("-o <output>"));

    // Corrupt a valid file by flipping a byte inside the header CRC.
    assert_ok(&["set", doc_s, "k", "v"]);
    let mut bytes = fs::read(&doc).unwrap();
    bytes[12] ^= 0xFF;
    let corrupt = tmp.file("corrupt.velm");
    let corrupt_s = corrupt.to_str().unwrap();
    fs::write(&corrupt, bytes).unwrap();

    for cmd in [&["show", corrupt_s][..], &["inspect", corrupt_s][..]] {
        let out = run_cli(cmd);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("CRC-32 mismatch"),
            "unexpected stderr for {cmd:?}: {stderr}"
        );
    }

    let merge_out = tmp.file("out.velm");
    let bad_merge = run_cli(&["merge", corrupt_s, doc_s, "-o", merge_out.to_str().unwrap()]);
    assert!(!bad_merge.status.success());
    assert!(String::from_utf8_lossy(&bad_merge.stderr).contains("CRC-32 mismatch"));
}
