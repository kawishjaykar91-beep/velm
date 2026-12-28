use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_velm");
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
    Command::new(BIN).args(args).output().expect("execute velm")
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
    assert_eq!(
        assert_ok(&["--version"]).trim(),
        "velm 0.1.0-dev (format v1)"
    );
    assert_eq!(assert_ok(&["-V"]).trim(), "velm 0.1.0-dev (format v1)");

    let help = assert_ok(&["--help"]);
    assert!(help.contains("velm create <path>"));
    assert!(help.contains("velm sadd <path> <key> [<element>] [--type string|i64|bool|null|hex] [--actor <32-hex-chars>]"));
    assert!(help.contains("velm srem <path> <key> [<element>] [--type string|i64|bool|null|hex] [--actor <32-hex-chars>]"));
    assert!(help.contains("velm show <path> [--at <node-prefix>]"));
    assert!(help.contains("velm history <path> [--limit <n>] [--reverse]"));
    assert!(help.contains("velm diff <file_a> <file_b>"));
    assert!(help.contains("velm diff <path> --from <prefix_a> --to <prefix_b>"));
    assert!(help.contains("velm checkpoint <path>"));
    assert!(help.contains("velm verify <path> [--max-chunk-bytes <n>]"));
    assert!(help.contains("velm merge <file_a> <file_b> -o <output>"));
    assert!(help.contains("--type null"));
    assert!(!help.contains("velm-cli"));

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
    assert_ok(&[
        "set",
        alice_s,
        "alice_note",
        "from alice",
        "--actor",
        alice_actor,
    ]);

    // Bob edits offline (lamport 4, 5). At lamport 4, Bob's actor_id > Alice's actor_id.
    assert_ok(&["set", bob_s, "status", "bob", "--actor", bob_actor]);
    assert_ok(&["set", bob_s, "bob_note", "from bob", "--actor", bob_actor]);

    let summary_ab = assert_ok(&["merge", alice_s, bob_s, "-o", merged_ab_s]);
    assert!(summary_ab.contains("8 nodes, 2 heads, 4 keys"));

    assert_ok(&["merge", bob_s, alice_s, "-o", merged_ba_s]);

    let bytes_ab = fs::read(&merged_ab).unwrap();
    let bytes_ba = fs::read(&merged_ba).unwrap();
    assert_eq!(
        bytes_ab, bytes_ba,
        "merged files must be byte-for-byte identical"
    );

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

#[test]
fn history_empty_linear_fork_merge_reverse_and_limit() {
    let tmp = TempDir::new("history");
    let base = tmp.file("base.velm");
    let branch_a = tmp.file("branch_a.velm");
    let branch_b = tmp.file("branch_b.velm");
    let merged = tmp.file("merged.velm");

    let base_s = base.to_str().unwrap();
    let a_s = branch_a.to_str().unwrap();
    let b_s = branch_b.to_str().unwrap();
    let m_s = merged.to_str().unwrap();

    assert_ok(&["create", base_s]);
    assert_eq!(assert_ok(&["history", base_s]).trim(), "(no history)");

    let h1 = assert_ok(&[
        "set",
        base_s,
        "title",
        "v1",
        "--actor",
        "01010101010101010101010101010101",
    ]);
    let h2 = assert_ok(&[
        "set",
        base_s,
        "count",
        "10",
        "--type",
        "i64",
        "--actor",
        "01010101010101010101010101010101",
    ]);
    let h3 = assert_ok(&[
        "del",
        base_s,
        "count",
        "--actor",
        "01010101010101010101010101010101",
    ]);
    let id1 = &h1.trim()[..12];
    let id2 = &h2.trim()[..12];
    let id3 = &h3.trim()[..12];

    // Default order: newest-first.
    let hist = assert_ok(&["history", base_s]);
    let header_lines: Vec<&str> = hist.lines().filter(|l| l.contains("lamport=")).collect();
    assert_eq!(header_lines.len(), 3, "expected 3 entries:\n{hist}");
    assert!(
        header_lines[0].starts_with(id3),
        "expected h3 first:\n{hist}"
    );
    assert!(
        header_lines[1].starts_with(id2),
        "expected h2 second:\n{hist}"
    );
    assert!(
        header_lines[2].starts_with(id1),
        "expected h1 third:\n{hist}"
    );
    assert!(hist.contains("[HEAD]"));
    assert!(hist.contains("[ROOT]"));
    assert!(hist.contains("parents: none"));
    assert!(hist.contains("SET title = \"v1\""));
    assert!(hist.contains("SET count = 10"));
    assert!(hist.contains("DEL count"));

    // --reverse: oldest-first.
    let rev = assert_ok(&["history", base_s, "--reverse"]);
    let rev_headers: Vec<&str> = rev.lines().filter(|l| l.contains("lamport=")).collect();
    assert_eq!(rev_headers.len(), 3);
    assert!(rev_headers[0].starts_with(id1), "expected h1 first:\n{rev}");
    assert!(
        rev_headers[1].starts_with(id2),
        "expected h2 second:\n{rev}"
    );
    assert!(rev_headers[2].starts_with(id3), "expected h3 third:\n{rev}");

    // --limit 2: newest two commit entries only (id1 may still appear in id2's `parents:` line).
    let limited = assert_ok(&["history", base_s, "--limit", "2"]);
    let limited_headers: Vec<&str> = limited.lines().filter(|l| l.contains("lamport=")).collect();
    assert_eq!(limited_headers.len(), 2, "expected 2 entries:\n{limited}");
    assert!(limited_headers[0].starts_with(id3));
    assert!(limited_headers[1].starts_with(id2));
    assert!(!limited_headers.iter().any(|l| l.starts_with(id1)));

    // Invalid --limit values.
    let zero_limit = run_cli(&["history", base_s, "--limit", "0"]);
    assert!(!zero_limit.status.success());
    assert!(String::from_utf8_lossy(&zero_limit.stderr).contains("must be >= 1"));

    let bad_limit = run_cli(&["history", base_s, "--limit", "abc"]);
    assert!(!bad_limit.status.success());
    assert!(String::from_utf8_lossy(&bad_limit.stderr).contains("invalid --limit"));

    // Fork + merge shows both branch heads and a 2-parent merge node.
    fs::copy(&base, &branch_a).unwrap();
    fs::copy(&base, &branch_b).unwrap();
    let ha = assert_ok(&[
        "set",
        a_s,
        "a",
        "1",
        "--actor",
        "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a",
    ]);
    let hb = assert_ok(&[
        "set",
        b_s,
        "b",
        "2",
        "--actor",
        "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b",
    ]);
    assert_ok(&["merge", a_s, b_s, "-o", m_s]);

    let merged_hist = assert_ok(&["history", m_s]);
    assert_eq!(merged_hist.matches("[HEAD]").count(), 2);
    assert!(merged_hist.contains(&ha.trim()[..12]));
    assert!(merged_hist.contains(&hb.trim()[..12]));
}

#[test]
fn show_at_time_travel_and_prefix_errors() {
    let tmp = TempDir::new("show_at");
    let doc = tmp.file("doc.velm");
    let doc_s = doc.to_str().unwrap();
    let actor = "0102030405060708090a0b0c0d0e0f10";

    assert_ok(&["create", doc_s]);
    assert_ok(&["set", doc_s, "status", "draft", "--actor", actor]);
    let h2 = assert_ok(&["set", doc_s, "temp", "v1", "--actor", actor]);
    let h3 = assert_ok(&["set", doc_s, "status", "final", "--actor", actor]);
    assert_ok(&["del", doc_s, "temp", "--actor", actor]);

    // Uppercase short prefix at h2.
    let p2 = h2.trim()[..10].to_ascii_uppercase();
    assert_eq!(
        assert_ok(&["show", doc_s, "--at", &p2]),
        "status = \"draft\"\ntemp = \"v1\"\n"
    );

    // Short prefix at h3.
    let p3 = &h3.trim()[..10];
    assert_eq!(
        assert_ok(&["show", doc_s, "--at", p3]),
        "status = \"final\"\ntemp = \"v1\"\n"
    );

    // Current head omits deleted key.
    assert_eq!(assert_ok(&["show", doc_s]), "status = \"final\"\n");

    // Prefix errors.
    let missing = run_cli(&["show", doc_s, "--at", "ffffffffffffffff"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no node matches"));

    let invalid = run_cli(&["show", doc_s, "--at", "not-hex"]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid node ID prefix"));
}

#[test]
fn diff_files_and_diff_nodes_cover_all_change_types() {
    let tmp = TempDir::new("diff");
    let base = tmp.file("base.velm");
    let alice = tmp.file("alice.velm");
    let bob = tmp.file("bob.velm");
    let merged = tmp.file("merged.velm");

    let base_s = base.to_str().unwrap();
    let alice_s = alice.to_str().unwrap();
    let bob_s = bob.to_str().unwrap();
    let merged_s = merged.to_str().unwrap();

    assert_ok(&["create", base_s]);
    assert_ok(&[
        "set",
        base_s,
        "keep",
        "same",
        "--actor",
        "01010101010101010101010101010101",
    ]);
    let h_base = assert_ok(&[
        "set",
        base_s,
        "status",
        "draft",
        "--actor",
        "01010101010101010101010101010101",
    ]);
    assert_ok(&[
        "set",
        base_s,
        "temp",
        "old",
        "--actor",
        "01010101010101010101010101010101",
    ]);

    // Identical files -> (no differences).
    assert_eq!(
        assert_ok(&["diff", base_s, base_s]).trim(),
        "(no differences)"
    );

    fs::copy(&base, &alice).unwrap();
    fs::copy(&base, &bob).unwrap();

    assert_ok(&[
        "set",
        alice_s,
        "status",
        "review",
        "--actor",
        "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a",
    ]);
    assert_ok(&[
        "del",
        alice_s,
        "temp",
        "--actor",
        "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a",
    ]);
    let ha = assert_ok(&[
        "set",
        alice_s,
        "added",
        "42",
        "--type",
        "i64",
        "--actor",
        "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a",
    ]);

    let file_diff = assert_ok(&["diff", base_s, alice_s]);
    let expected_diff = "\
+ added = 42
~ status: \"draft\" -> \"review\"
- temp = \"old\"
";
    assert_eq!(file_diff, expected_diff);

    // Node-to-node diff across linear edits.
    assert_ok(&["merge", alice_s, bob_s, "-o", merged_s]);
    let node_diff = assert_ok(&[
        "diff",
        merged_s,
        "--from",
        &h_base.trim()[..10],
        "--to",
        &ha.trim()[..10],
    ]);
    assert_eq!(
        node_diff,
        "+ added = 42\n~ status: \"draft\" -> \"review\"\n"
    );

    // Diverged branch diff inside merged file.
    let hb = assert_ok(&[
        "set",
        bob_s,
        "status",
        "shipped",
        "--actor",
        "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b",
    ]);
    assert_ok(&["merge", alice_s, bob_s, "-o", merged_s]);
    let branch_diff = assert_ok(&[
        "diff",
        merged_s,
        "--from",
        &ha.trim()[..10],
        "--to",
        &hb.trim()[..10],
    ]);
    assert_eq!(
        branch_diff,
        "- added = 42\n~ status: \"review\" -> \"shipped\"\n+ temp = \"old\"\n"
    );

    // Missing --to flag fails cleanly.
    let missing_to = run_cli(&["diff", merged_s, "--from", &ha.trim()[..10]]);
    assert!(!missing_to.status.success());
    assert!(String::from_utf8_lossy(&missing_to.stderr).contains("usage: velm diff"));
}

#[test]
fn verify_empty_forked_merged_and_corrupt() {
    let tmp = TempDir::new("verify");
    let empty = tmp.file("empty.velm");
    let base = tmp.file("base.velm");
    let alice = tmp.file("alice.velm");
    let bob = tmp.file("bob.velm");
    let merged = tmp.file("merged.velm");
    let corrupt = tmp.file("corrupt.velm");

    let empty_s = empty.to_str().unwrap();
    let base_s = base.to_str().unwrap();
    let alice_s = alice.to_str().unwrap();
    let bob_s = bob.to_str().unwrap();
    let merged_s = merged.to_str().unwrap();
    let corrupt_s = corrupt.to_str().unwrap();

    // Empty file report.
    assert_ok(&["create", empty_s]);
    let empty_report = assert_ok(&["verify", empty_s]);
    assert!(empty_report.contains("status: OK"));
    assert!(empty_report.contains("size: 16 bytes"));
    assert!(empty_report.contains("format: v1 (flags: 0x00)"));
    assert!(empty_report.contains("chunks: 0 (unique nodes: 0, duplicates: 0)"));
    assert!(empty_report.contains("ops: 0, active keys: 0, max lamport: 0"));
    assert!(empty_report.contains("roots: 0, heads: 0"));

    // Multi-actor forked + merged file with overwrite and delete.
    assert_ok(&["create", base_s]);
    assert_ok(&[
        "set",
        base_s,
        "title",
        "v1",
        "--actor",
        "01010101010101010101010101010101",
    ]);
    assert_ok(&[
        "set",
        base_s,
        "temp",
        "drop",
        "--actor",
        "01010101010101010101010101010101",
    ]);

    fs::copy(&base, &alice).unwrap();
    fs::copy(&base, &bob).unwrap();
    assert_ok(&[
        "set",
        alice_s,
        "title",
        "alice",
        "--actor",
        "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a",
    ]);
    assert_ok(&[
        "del",
        alice_s,
        "temp",
        "--actor",
        "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a",
    ]);
    assert_ok(&[
        "set",
        bob_s,
        "note",
        "hello",
        "--actor",
        "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b",
    ]);
    assert_ok(&["merge", alice_s, bob_s, "-o", merged_s]);

    let merged_bytes = fs::read(&merged).unwrap();
    let report = assert_ok(&["verify", merged_s]);
    assert!(report.contains("status: OK"));
    assert!(report.contains(&format!("size: {} bytes", merged_bytes.len())));
    assert!(report.contains("format: v1 (flags: 0x00)"));
    assert!(report.contains("chunks: 5 (unique nodes: 5, duplicates: 0)"));
    assert!(report.contains("ops: 5, active keys: 2, max lamport: 4"));
    assert!(report.contains("roots: 1, heads: 2"));

    // Flip a single byte inside a chunk payload and confirm verify fails.
    let mut bad = merged_bytes;
    let mid = bad.len() / 2;
    bad[mid] ^= 0x01;
    fs::write(&corrupt, bad).unwrap();
    let fail = run_cli(&["verify", corrupt_s]);
    assert!(!fail.status.success());
    let stderr = String::from_utf8_lossy(&fail.stderr);
    assert!(
        stderr.contains("verification failed"),
        "unexpected stderr: {stderr}"
    );
}

#[test]
fn verify_max_chunk_bytes_and_atomic_write_hygiene() {
    let tmp = TempDir::new("atomic");
    let doc = tmp.file("doc.velm");
    let other = tmp.file("other.velm");
    let merged = tmp.file("merged.velm");

    let doc_s = doc.to_str().unwrap();
    let other_s = other.to_str().unwrap();
    let merged_s = merged.to_str().unwrap();

    assert_ok(&["create", doc_s]);
    assert_ok(&["set", doc_s, "k1", "hello world"]);
    assert_ok(&["set", doc_s, "k2", "temp"]);
    assert_ok(&["del", doc_s, "k2"]);

    assert_ok(&["create", other_s]);
    assert_ok(&["set", other_s, "k3", "42", "--type", "i64"]);
    assert_ok(&["merge", doc_s, other_s, "-o", merged_s]);

    // No stray temporary files should remain anywhere in the target directory.
    let stray: Vec<String> = fs::read_dir(&tmp.path)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp"))
        .collect();
    assert!(stray.is_empty(), "found stray temp files: {stray:?}");

    // Generous limit passes; small limit fails with ChunkTooLarge; 0 rejected.
    let ok = assert_ok(&["verify", merged_s, "--max-chunk-bytes", "1024"]);
    assert!(ok.contains("status: OK"));

    let too_small = run_cli(&["verify", merged_s, "--max-chunk-bytes", "16"]);
    assert!(!too_small.status.success());
    assert!(String::from_utf8_lossy(&too_small.stderr).contains("exceeds maximum"));

    let zero = run_cli(&["verify", merged_s, "--max-chunk-bytes", "0"]);
    assert!(!zero.status.success());
    assert!(String::from_utf8_lossy(&zero.stderr).contains("must be >= 1"));
}

#[test]
fn sadd_srem_all_types_empty_omission_and_namespace_independence() {
    let tmp = TempDir::new("orset_crud");
    let doc = tmp.file("doc.velm");
    let doc_s = doc.to_str().unwrap();
    let actor = "0102030405060708090a0b0c0d0e0f10";

    assert_ok(&["create", doc_s]);
    // Register and OR-Set share the key "tags" without colliding.
    assert_ok(&["set", doc_s, "tags", "reg-value", "--actor", actor]);
    assert_ok(&["sadd", doc_s, "tags", "--type", "null", "--actor", actor]);
    assert_ok(&[
        "sadd", doc_s, "tags", "true", "--type", "bool", "--actor", actor,
    ]);
    assert_ok(&[
        "sadd", doc_s, "tags", "-7", "--type", "i64", "--actor", actor,
    ]);
    assert_ok(&[
        "sadd", doc_s, "tags", "CAFE", "--type", "hex", "--actor", actor,
    ]);
    assert_ok(&["sadd", doc_s, "tags", "rust", "--actor", actor]);
    assert_ok(&[
        "sadd", doc_s, "solo", "null", "--type", "null", "--actor", actor,
    ]);
    assert_ok(&["srem", doc_s, "solo", "--type", "null", "--actor", actor]);

    // Elements are ordered canonically by (tag, payload), and empty "solo" is omitted.
    let expected = "\
tags = \"reg-value\"
set tags = {null, true, -7, 0xcafe, \"rust\"}
";
    assert_eq!(assert_ok(&["show", doc_s]), expected);

    let report = assert_ok(&["verify", doc_s]);
    assert!(report.contains("status: OK"));
}

#[test]
fn offline_fork_or_set_add_wins_merge_is_byte_identical() {
    let tmp = TempDir::new("orset_merge");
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
    assert_ok(&["sadd", base_s, "tags", "rust", "--actor", base_actor]);
    assert_ok(&["sadd", base_s, "tags", "crdt", "--actor", base_actor]);

    fs::copy(&base, &alice).unwrap();
    fs::copy(&base, &bob).unwrap();

    // Alice removes observed "crdt" offline.
    assert_ok(&["srem", alice_s, "tags", "crdt", "--actor", alice_actor]);

    // Bob concurrently adds "crdt" and "binary" offline.
    assert_ok(&["sadd", bob_s, "tags", "crdt", "--actor", bob_actor]);
    assert_ok(&["sadd", bob_s, "tags", "binary", "--actor", bob_actor]);

    let summary_ab = assert_ok(&["merge", alice_s, bob_s, "-o", merged_ab_s]);
    assert!(summary_ab.contains("5 nodes, 2 heads, 0 keys, 1 sets"));

    assert_ok(&["merge", bob_s, alice_s, "-o", merged_ba_s]);

    let bytes_ab = fs::read(&merged_ab).unwrap();
    let bytes_ba = fs::read(&merged_ba).unwrap();
    assert_eq!(
        bytes_ab, bytes_ba,
        "merged OR-Set files must be byte-identical"
    );

    let verify = assert_ok(&["verify", merged_ab_s]);
    assert!(verify.contains("status: OK"));

    let expected_show = "set tags = {\"binary\", \"crdt\", \"rust\"}\n";
    assert_eq!(assert_ok(&["show", merged_ab_s]), expected_show);
    assert_eq!(assert_ok(&["show", merged_ba_s]), expected_show);
}

#[test]
fn history_show_at_and_diff_with_or_sets() {
    let tmp = TempDir::new("orset_hist_diff");
    let doc_a = tmp.file("a.velm");
    let doc_b = tmp.file("b.velm");
    let a_s = doc_a.to_str().unwrap();
    let b_s = doc_b.to_str().unwrap();
    let actor = "01010101010101010101010101010101";

    assert_ok(&["create", a_s]);
    let h1 = assert_ok(&["sadd", a_s, "tags", "alpha", "--actor", actor]);
    let h2 = assert_ok(&["sadd", a_s, "tags", "beta", "--actor", actor]);
    fs::copy(&doc_a, &doc_b).unwrap();

    let h3 = assert_ok(&["srem", a_s, "tags", "alpha", "--actor", actor]);
    assert_ok(&["sadd", a_s, "tags", "gamma", "--actor", actor]);

    let hist = assert_ok(&["history", a_s]);
    assert!(hist.contains("SADD tags += \"alpha\""));
    assert!(hist.contains("SADD tags += \"beta\""));
    assert!(hist.contains("SREM tags -= \"alpha\""));
    assert!(hist.contains("SADD tags += \"gamma\""));

    assert_eq!(
        assert_ok(&["show", a_s, "--at", &h2.trim()[..10]]),
        "set tags = {\"alpha\", \"beta\"}\n"
    );
    assert_eq!(
        assert_ok(&["show", a_s, "--at", &h3.trim()[..10]]),
        "set tags = {\"beta\"}\n"
    );

    let file_diff = assert_ok(&["diff", b_s, a_s]);
    assert_eq!(
        file_diff,
        "+ set tags += \"gamma\"\n- set tags -= \"alpha\"\n"
    );

    let node_diff = assert_ok(&[
        "diff",
        a_s,
        "--from",
        &h1.trim()[..10],
        "--to",
        &h3.trim()[..10],
    ]);
    assert_eq!(
        node_diff,
        "+ set tags += \"beta\"\n- set tags -= \"alpha\"\n"
    );
}

#[test]
fn checkpoint_on_empty_file_verify_inspect_and_no_stray_tmp() {
    let tmp = TempDir::new("cp_empty");
    let doc = tmp.file("empty.velm");
    let doc_s = doc.to_str().unwrap();

    assert_ok(&["create", doc_s]);
    let summary = assert_ok(&["checkpoint", doc_s]);
    assert!(summary.contains("0 nodes, 0 heads, 0 keys, 0 sets"));

    let verify = assert_ok(&["verify", doc_s]);
    assert!(verify.contains("status: OK"));
    assert!(verify.contains("checkpoints: 1"));
    assert!(verify.contains("latest checkpoint heads: (empty)"));

    let inspect = assert_ok(&["inspect", doc_s]);
    assert!(inspect.contains("checkpoints: 1"));
    assert!(
        inspect
            .contains("latest checkpoint: nodes=0, max_lamport=0, keys=0, sets=0, heads=[(empty)]")
    );

    let stray: Vec<String> = fs::read_dir(&tmp.path)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp"))
        .collect();
    assert!(stray.is_empty(), "found stray temp files: {stray:?}");
}

#[test]
fn checkpoint_forked_merged_corrupt_and_merge_strips_checkpoint() {
    let tmp = TempDir::new("cp_full");
    let base = tmp.file("base.velm");
    let alice = tmp.file("alice.velm");
    let bob = tmp.file("bob.velm");
    let merged = tmp.file("merged.velm");
    let remerged = tmp.file("remerged.velm");
    let corrupt = tmp.file("corrupt.velm");

    let base_s = base.to_str().unwrap();
    let alice_s = alice.to_str().unwrap();
    let bob_s = bob.to_str().unwrap();
    let merged_s = merged.to_str().unwrap();
    let remerged_s = remerged.to_str().unwrap();
    let corrupt_s = corrupt.to_str().unwrap();

    let base_actor = "01010101010101010101010101010101";
    let alice_actor = "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
    let bob_actor = "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b";

    assert_ok(&["create", base_s]);
    assert_ok(&["set", base_s, "title", "VELM", "--actor", base_actor]);
    assert_ok(&["sadd", base_s, "tags", "rust", "--actor", base_actor]);

    fs::copy(&base, &alice).unwrap();
    fs::copy(&base, &bob).unwrap();

    let ha = assert_ok(&["set", alice_s, "status", "ok", "--actor", alice_actor]);
    let hb = assert_ok(&["sadd", bob_s, "tags", "crdt", "--actor", bob_actor]);

    assert_ok(&["merge", alice_s, bob_s, "-o", merged_s]);
    let size_before = fs::read(&merged).unwrap().len();
    let show_before = assert_ok(&["show", merged_s]);

    let cp_summary = assert_ok(&["checkpoint", merged_s]);
    assert!(cp_summary.contains("4 nodes, 2 heads, 2 keys, 1 sets"));

    let cp_bytes = fs::read(&merged).unwrap();
    assert!(
        cp_bytes.len() > size_before,
        "checkpointed file should be larger ({} vs {size_before})",
        cp_bytes.len()
    );

    let show_after = assert_ok(&["show", merged_s]);
    assert_eq!(show_after, show_before);

    let id_a = &ha.trim()[..12];
    let id_b = &hb.trim()[..12];
    let verify = assert_ok(&["verify", merged_s]);
    assert!(verify.contains("status: OK"));
    assert!(verify.contains("checkpoints: 1"));
    assert!(verify.contains(id_a));
    assert!(verify.contains(id_b));

    let inspect = assert_ok(&["inspect", merged_s]);
    assert!(inspect.contains("checkpoints: 1"));
    assert!(inspect.contains("latest checkpoint: nodes=4, max_lamport=3, keys=2, sets=1"));
    assert!(inspect.contains(id_a));
    assert!(inspect.contains(id_b));

    // Flip a byte inside the trailing CHECKPOINT chunk (inside payload/CRC near the end).
    let mut bad = cp_bytes;
    let last = bad.len() - 6;
    bad[last] ^= 0x01;
    fs::write(&corrupt, bad).unwrap();

    for cmd in [&["verify", corrupt_s][..], &["show", corrupt_s][..]] {
        let out = run_cli(cmd);
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).trim().is_empty());
    }

    // Merging a checkpointed file emits a clean CHANGE_NODE-only file (checkpoints: 0).
    assert_ok(&["merge", merged_s, alice_s, "-o", remerged_s]);
    let reverify = assert_ok(&["verify", remerged_s]);
    assert!(reverify.contains("status: OK"));
    assert!(reverify.contains("checkpoints: 0"));
    assert!(reverify.contains("latest checkpoint heads: none"));
    assert_eq!(assert_ok(&["show", remerged_s]), show_before);
}

#[test]
fn double_dash_separator_and_negative_i64_values() {
    let tmp = TempDir::new("double_dash");
    let doc = tmp.file("doc.velm");
    let doc_s = doc.to_str().unwrap();

    assert_ok(&["create", doc_s]);
    assert_ok(&["set", doc_s, "note", "--", "--hello"]);
    assert_ok(&["set", doc_s, "--", "--flag-key", "val"]);
    assert_ok(&["set", doc_s, "temp", "-42", "--type", "i64"]);
    assert_ok(&["sadd", doc_s, "flags", "--", "--verbose"]);
    assert_ok(&["sadd", doc_s, "flags", "--", "--quiet"]);
    assert_ok(&["srem", doc_s, "flags", "--", "--quiet"]);
    assert_ok(&["del", doc_s, "--", "--flag-key"]);

    let expected = "\
note = \"--hello\"
temp = -42
set flags = {\"--verbose\"}
";
    assert_eq!(assert_ok(&["show", doc_s]), expected);
}

#[test]
fn duplicate_flags_and_flag_as_value_are_rejected() {
    let tmp = TempDir::new("strict_flags");
    let doc = tmp.file("doc.velm");
    let out_a = tmp.file("a.velm");
    let out_b = tmp.file("b.velm");
    let doc_s = doc.to_str().unwrap();
    let actor = "01010101010101010101010101010101";

    assert_ok(&["create", doc_s]);

    let cases: &[(&[&str], &str)] = &[
        (
            &["set", doc_s, "k", "1", "--type", "i64", "--type", "bool"],
            "duplicate option `--type`",
        ),
        (
            &["set", doc_s, "k", "v", "--actor", actor, "--actor", actor],
            "duplicate option `--actor`",
        ),
        (
            &["history", doc_s, "--reverse", "--reverse"],
            "duplicate option `--reverse`",
        ),
        (
            &["history", doc_s, "--limit", "1", "--limit", "2"],
            "duplicate option `--limit`",
        ),
        (
            &[
                "merge",
                doc_s,
                doc_s,
                "-o",
                out_a.to_str().unwrap(),
                "-o",
                out_b.to_str().unwrap(),
            ],
            "duplicate option `-o`",
        ),
        (
            &[
                "verify",
                doc_s,
                "--max-chunk-bytes",
                "1024",
                "--max-chunk-bytes",
                "2048",
            ],
            "duplicate option `--max-chunk-bytes`",
        ),
        (
            &["set", doc_s, "k", "v", "--type", "--actor", actor],
            "missing or invalid value after `--type`",
        ),
    ];

    for (args, expected_err) in cases {
        let out = run_cli(args);
        assert!(!out.status.success(), "expected failure for {args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_err),
            "for {args:?}, expected `{expected_err}` in stderr, got: {stderr}"
        );
    }
}

#[test]
fn cli_verify_and_show_agree_on_lamport_order_violation() {
    use velm_core::{ActorId, ChangeNode, Op, Value, encode_velm_file};

    let tmp = TempDir::new("lamport_consistency");
    let bad = tmp.file("bad_lamport.velm");
    let bad_s = bad.to_str().unwrap();

    let parent = ChangeNode {
        actor_id: ActorId::new([0x01; 16]),
        lamport: 5,
        parents: vec![],
        ops: vec![Op::SetRegister {
            key: "p".to_owned(),
            value: Value::I64(1),
        }],
    };
    let parent_id = parent.node_id().unwrap();
    let lower_child = ChangeNode {
        actor_id: ActorId::new([0x02; 16]),
        lamport: 3,
        parents: vec![parent_id],
        ops: vec![],
    };
    let bytes = encode_velm_file(&[parent, lower_child]).unwrap();
    fs::write(&bad, bytes).unwrap();

    for args in [&["verify", bad_s][..], &["show", bad_s][..]] {
        let out = run_cli(args);
        assert!(!out.status.success(), "expected failure for {args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("lamport order violation"),
            "expected lamport order violation for {args:?}, got: {stderr}"
        );
        assert!(
            !stderr.contains("missing parent"),
            "must not report missing parent for {args:?}, got: {stderr}"
        );
    }
}
