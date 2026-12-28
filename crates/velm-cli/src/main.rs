use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use velm_core::{
    ActorId, DEFAULT_MAX_CHUNK_BYTES, DiffEntry, FORMAT_VERSION, NodeHash, Op, Value, VelmDoc,
    decode_and_verify_with_limit, sha256, verify_velm_bytes, verify_velm_bytes_with_limit,
};

const VERSION_BANNER: &str = "velm 0.1.0-dev";
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn usage() -> String {
    format!(
        "\
{VERSION_BANNER} (format v{FORMAT_VERSION})

Usage:
  velm create <path>
  velm set <path> <key> [<value>] [--type string|i64|bool|null|hex] [--actor <32-hex-chars>]
  velm del <path> <key> [--actor <32-hex-chars>]
  velm sadd <path> <key> [<element>] [--type string|i64|bool|null|hex] [--actor <32-hex-chars>]
  velm srem <path> <key> [<element>] [--type string|i64|bool|null|hex] [--actor <32-hex-chars>]
  velm show <path> [--at <node-prefix>]
  velm history <path> [--limit <n>] [--reverse]
  velm diff <file_a> <file_b>
  velm diff <path> --from <prefix_a> --to <prefix_b>
  velm inspect <path>
  velm checkpoint <path>
  velm verify <path> [--max-chunk-bytes <n>]
  velm merge <file_a> <file_b> -o <output>

Options:
  -h, --help      Print this help message
  -V, --version   Print version information

Notes:
  - Default value type for `set`, `sadd`, and `srem` is `string`.
  - For `--type null`, `<value>` / `<element>` may be omitted or set to `null`.
  - `--actor` accepts exactly 32 hex characters (16 bytes); if omitted, an ActorId is derived automatically.
  - Pass `--` before positional arguments that start with `--`.
"
    )
}

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    if let Err(err) = run(&args) {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run(args: &[OsString]) -> Result<(), String> {
    let Some(first_os) = args.first() else {
        print!("{}", usage());
        return Ok(());
    };
    let first = os_to_str(first_os, "command")?;

    match first {
        "-V" | "--version" => {
            if args.len() != 1 {
                return Err("unexpected extra arguments after --version".to_owned());
            }
            println!("{VERSION_BANNER} (format v{FORMAT_VERSION})");
            Ok(())
        }
        "-h" | "--help" => {
            print!("{}", usage());
            Ok(())
        }
        "create" => cmd_create(&args[1..]),
        "set" => cmd_set(&args[1..]),
        "del" => cmd_del(&args[1..]),
        "sadd" => cmd_sadd(&args[1..]),
        "srem" => cmd_srem(&args[1..]),
        "show" => cmd_show(&args[1..]),
        "history" => cmd_history(&args[1..]),
        "diff" => cmd_diff(&args[1..]),
        "inspect" => cmd_inspect(&args[1..]),
        "checkpoint" => cmd_checkpoint(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        "merge" => cmd_merge(&args[1..]),
        other => Err(format!(
            "unknown command `{other}` (run with --help for usage)"
        )),
    }
}

fn os_to_str<'a>(arg: &'a OsString, label: &str) -> Result<&'a str, String> {
    arg.to_str()
        .ok_or_else(|| format!("invalid UTF-8 in {label}"))
}

fn take_option_str<'a>(
    args: &'a [OsString],
    idx: &mut usize,
    flag: &str,
) -> Result<&'a str, String> {
    *idx += 1;
    let raw = args
        .get(*idx)
        .ok_or_else(|| format!("missing value after `{flag}`"))?;
    let s = os_to_str(raw, flag)?;
    if s.starts_with("--") {
        return Err(format!("missing or invalid value after `{flag}`: `{s}`"));
    }
    Ok(s)
}

fn take_option_path(args: &[OsString], idx: &mut usize, flag: &str) -> Result<PathBuf, String> {
    *idx += 1;
    let raw = args
        .get(*idx)
        .ok_or_else(|| format!("missing path after `{flag}`"))?;
    Ok(PathBuf::from(raw))
}

fn set_once<T>(slot: &mut Option<T>, value: T, flag: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate option `{flag}`"));
    }
    *slot = Some(value);
    Ok(())
}

fn parse_positionals_only(
    cmd_name: &str,
    usage_line: &str,
    args: &[OsString],
    expected: usize,
) -> Result<Vec<PathBuf>, String> {
    let mut positionals = Vec::new();
    let mut end_of_opts = false;

    for arg in args {
        if !end_of_opts && let Some(s) = arg.to_str() {
            if s == "--" {
                end_of_opts = true;
                continue;
            }
            if s.starts_with("--") {
                return Err(format!("unknown option `{s}` for `{cmd_name}`"));
            }
        }
        positionals.push(PathBuf::from(arg));
    }

    if positionals.len() != expected {
        return Err(usage_line.to_owned());
    }
    Ok(positionals)
}

fn cmd_create(args: &[OsString]) -> Result<(), String> {
    let pos = parse_positionals_only("create", "usage: velm create <path>", args, 1)?;
    let path = &pos[0];
    let bytes = VelmDoc::new()
        .to_bytes()
        .map_err(|e| format!("failed to encode empty document: {e}"))?;

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| {
            if e.kind() == ErrorKind::AlreadyExists {
                format!("file already exists: {}", path.display())
            } else {
                format!("failed to create `{}`: {e}", path.display())
            }
        })?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("failed to write `{}`: {e}", path.display()))?;
    Ok(())
}

fn cmd_set(args: &[OsString]) -> Result<(), String> {
    let (path, key, value, actor) = parse_typed_op_args("set", "value", args)?;
    let mut doc = load_doc(&path)?;
    let node_id = doc
        .commit_ops(actor, vec![Op::SetRegister { key, value }])
        .map_err(|e| format!("failed to commit set operation: {e}"))?;
    save_doc(&path, &doc)?;
    println!("{node_id}");
    Ok(())
}

fn cmd_sadd(args: &[OsString]) -> Result<(), String> {
    let (path, key, element, actor) = parse_typed_op_args("sadd", "element", args)?;
    let mut doc = load_doc(&path)?;
    let node_id = doc
        .commit_ops(actor, vec![Op::OrSetAdd { key, element }])
        .map_err(|e| format!("failed to commit sadd operation: {e}"))?;
    save_doc(&path, &doc)?;
    println!("{node_id}");
    Ok(())
}

fn cmd_srem(args: &[OsString]) -> Result<(), String> {
    let (path, key, element, actor) = parse_typed_op_args("srem", "element", args)?;
    let mut doc = load_doc(&path)?;
    let node_id = doc
        .commit_ops(actor, vec![Op::OrSetRemove { key, element }])
        .map_err(|e| format!("failed to commit srem operation: {e}"))?;
    save_doc(&path, &doc)?;
    println!("{node_id}");
    Ok(())
}

fn parse_typed_op_args(
    cmd_name: &str,
    value_label: &str,
    args: &[OsString],
) -> Result<(PathBuf, String, Value, ActorId), String> {
    let mut positionals: Vec<&OsString> = Vec::new();
    let mut value_type: Option<&str> = None;
    let mut actor_arg: Option<&str> = None;
    let mut end_of_opts = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !end_of_opts && let Some(s) = arg.to_str() {
            match s {
                "--" => {
                    end_of_opts = true;
                    i += 1;
                    continue;
                }
                "--type" => {
                    let v = take_option_str(args, &mut i, "--type")?;
                    set_once(&mut value_type, v, "--type")?;
                    i += 1;
                    continue;
                }
                "--actor" => {
                    let v = take_option_str(args, &mut i, "--actor")?;
                    set_once(&mut actor_arg, v, "--actor")?;
                    i += 1;
                    continue;
                }
                other if other.starts_with("--") => {
                    return Err(format!("unknown option `{other}` for `{cmd_name}`"));
                }
                _ => {}
            }
        }
        positionals.push(arg);
        i += 1;
    }

    if positionals.len() < 2 || positionals.len() > 3 {
        return Err(format!(
            "usage: velm {cmd_name} <path> <key> [<{value_label}>] [--type string|i64|bool|null|hex] [--actor <32-hex-chars>]"
        ));
    }

    let path = PathBuf::from(positionals[0]);
    let key = os_to_str(positionals[1], "key")?.to_owned();
    let raw_value = match positionals.get(2) {
        Some(v) => Some(os_to_str(v, value_label)?),
        None => None,
    };
    let value = parse_value(value_type.unwrap_or("string"), raw_value)?;
    let actor = resolve_actor(actor_arg, &path)?;
    Ok((path, key, value, actor))
}

fn cmd_del(args: &[OsString]) -> Result<(), String> {
    let mut positionals: Vec<&OsString> = Vec::new();
    let mut actor_arg: Option<&str> = None;
    let mut end_of_opts = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !end_of_opts && let Some(s) = arg.to_str() {
            match s {
                "--" => {
                    end_of_opts = true;
                    i += 1;
                    continue;
                }
                "--actor" => {
                    let v = take_option_str(args, &mut i, "--actor")?;
                    set_once(&mut actor_arg, v, "--actor")?;
                    i += 1;
                    continue;
                }
                other if other.starts_with("--") => {
                    return Err(format!("unknown option `{other}` for `del`"));
                }
                _ => {}
            }
        }
        positionals.push(arg);
        i += 1;
    }

    if positionals.len() != 2 {
        return Err("usage: velm del <path> <key> [--actor <32-hex-chars>]".to_owned());
    }

    let path = PathBuf::from(positionals[0]);
    let key = os_to_str(positionals[1], "key")?.to_owned();
    let actor = resolve_actor(actor_arg, &path)?;

    let mut doc = load_doc(&path)?;
    let node_id = doc
        .commit_ops(actor, vec![Op::DeleteRegister { key }])
        .map_err(|e| format!("failed to commit delete operation: {e}"))?;
    save_doc(&path, &doc)?;
    println!("{node_id}");
    Ok(())
}

fn cmd_show(args: &[OsString]) -> Result<(), String> {
    let mut positionals: Vec<PathBuf> = Vec::new();
    let mut at_prefix: Option<&str> = None;
    let mut end_of_opts = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !end_of_opts && let Some(s) = arg.to_str() {
            match s {
                "--" => {
                    end_of_opts = true;
                    i += 1;
                    continue;
                }
                "--at" => {
                    let v = take_option_str(args, &mut i, "--at")?;
                    set_once(&mut at_prefix, v, "--at")?;
                    i += 1;
                    continue;
                }
                other if other.starts_with("--") => {
                    return Err(format!("unknown option `{other}` for `show`"));
                }
                _ => {}
            }
        }
        positionals.push(PathBuf::from(arg));
        i += 1;
    }

    if positionals.len() != 1 {
        return Err("usage: velm show <path> [--at <node-prefix>]".to_owned());
    }

    let doc = load_doc(&positionals[0])?;
    let (state, sets) = match at_prefix {
        Some(prefix) => {
            let target = doc
                .resolve_prefix(prefix)
                .map_err(|e| format!("failed to resolve `--at {prefix}`: {e}"))?;
            let state = doc
                .materialize_at(target)
                .map_err(|e| format!("failed to materialize state at `{target}`: {e}"))?;
            let sets = doc
                .materialize_sets_at(target)
                .map_err(|e| format!("failed to materialize sets at `{target}`: {e}"))?;
            (state, sets)
        }
        None => (doc.materialize(), doc.materialize_sets()),
    };

    if state.is_empty() && sets.is_empty() {
        println!("(empty)");
        return Ok(());
    }

    for (key, value) in state {
        println!("{key} = {}", format_value(&value));
    }

    for (key, elements) in sets {
        let formatted: Vec<String> = elements.iter().map(format_value).collect();
        println!("set {key} = {{{}}}", formatted.join(", "));
    }
    Ok(())
}

fn cmd_history(args: &[OsString]) -> Result<(), String> {
    let mut positionals: Vec<PathBuf> = Vec::new();
    let mut limit: Option<usize> = None;
    let mut reverse = false;
    let mut end_of_opts = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !end_of_opts && let Some(s) = arg.to_str() {
            match s {
                "--" => {
                    end_of_opts = true;
                    i += 1;
                    continue;
                }
                "--limit" => {
                    let raw = take_option_str(args, &mut i, "--limit")?;
                    let parsed = raw.parse::<usize>().map_err(|_| {
                        format!("invalid --limit value `{raw}` (expected integer >= 1)")
                    })?;
                    if parsed == 0 {
                        return Err("invalid --limit value `0` (must be >= 1)".to_owned());
                    }
                    set_once(&mut limit, parsed, "--limit")?;
                    i += 1;
                    continue;
                }
                "--reverse" => {
                    if reverse {
                        return Err("duplicate option `--reverse`".to_owned());
                    }
                    reverse = true;
                    i += 1;
                    continue;
                }
                other if other.starts_with("--") => {
                    return Err(format!("unknown option `{other}` for `history`"));
                }
                _ => {}
            }
        }
        positionals.push(PathBuf::from(arg));
        i += 1;
    }

    if positionals.len() != 1 {
        return Err("usage: velm history <path> [--limit <n>] [--reverse]".to_owned());
    }

    let doc = load_doc(&positionals[0])?;
    if doc.is_empty() {
        println!("(no history)");
        return Ok(());
    }

    let roots: BTreeSet<NodeHash> = doc.roots().into_iter().collect();
    let heads: BTreeSet<NodeHash> = doc.heads().into_iter().collect();

    let mut entries = doc.topo_nodes();
    if !reverse {
        entries.reverse();
    }
    if let Some(n) = limit {
        entries.truncate(n);
    }

    for (node_id, node) in entries {
        let id_hex = node_id.to_string();
        let actor_hex = node.actor_id.to_string();
        let mut tags = Vec::new();
        if roots.contains(&node_id) {
            tags.push("[ROOT]");
        }
        if heads.contains(&node_id) {
            tags.push("[HEAD]");
        }

        if tags.is_empty() {
            println!(
                "{} lamport={} actor={}",
                &id_hex[..12],
                node.lamport,
                &actor_hex[..12]
            );
        } else {
            println!(
                "{} lamport={} actor={} {}",
                &id_hex[..12],
                node.lamport,
                &actor_hex[..12],
                tags.join(" ")
            );
        }

        if node.parents.is_empty() {
            println!("  parents: none");
        } else {
            let parent_labels: Vec<String> = node
                .parents
                .iter()
                .map(|p| p.to_string()[..12].to_owned())
                .collect();
            println!("  parents: {}", parent_labels.join(", "));
        }

        if node.ops.is_empty() {
            println!("  (no ops)");
        } else {
            for op in &node.ops {
                match op {
                    Op::SetRegister { key, value } => {
                        println!("  SET {key} = {}", format_value(value));
                    }
                    Op::DeleteRegister { key } => {
                        println!("  DEL {key}");
                    }
                    Op::OrSetAdd { key, element } => {
                        println!("  SADD {key} += {}", format_value(element));
                    }
                    Op::OrSetRemove { key, element } => {
                        println!("  SREM {key} -= {}", format_value(element));
                    }
                }
            }
        }
    }

    Ok(())
}

fn cmd_diff(args: &[OsString]) -> Result<(), String> {
    let mut positionals: Vec<PathBuf> = Vec::new();
    let mut from_prefix: Option<&str> = None;
    let mut to_prefix: Option<&str> = None;
    let mut end_of_opts = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !end_of_opts && let Some(s) = arg.to_str() {
            match s {
                "--" => {
                    end_of_opts = true;
                    i += 1;
                    continue;
                }
                "--from" => {
                    let v = take_option_str(args, &mut i, "--from")?;
                    set_once(&mut from_prefix, v, "--from")?;
                    i += 1;
                    continue;
                }
                "--to" => {
                    let v = take_option_str(args, &mut i, "--to")?;
                    set_once(&mut to_prefix, v, "--to")?;
                    i += 1;
                    continue;
                }
                other if other.starts_with("--") => {
                    return Err(format!("unknown option `{other}` for `diff`"));
                }
                _ => {}
            }
        }
        positionals.push(PathBuf::from(arg));
        i += 1;
    }

    let (diff, set_diff) = match (from_prefix, to_prefix, positionals.as_slice()) {
        (None, None, [file_a, file_b]) => {
            let doc_a = load_doc(file_a)?;
            let doc_b = load_doc(file_b)?;
            (doc_a.diff_with(&doc_b), doc_a.diff_sets_with(&doc_b))
        }
        (Some(from_p), Some(to_p), [path]) => {
            let doc = load_doc(path)?;
            let from_id = doc
                .resolve_prefix(from_p)
                .map_err(|e| format!("failed to resolve `--from {from_p}`: {e}"))?;
            let to_id = doc
                .resolve_prefix(to_p)
                .map_err(|e| format!("failed to resolve `--to {to_p}`: {e}"))?;
            let reg_diff = doc
                .diff_nodes(from_id, to_id)
                .map_err(|e| format!("diff failed: {e}"))?;
            let sets_diff = doc
                .diff_sets_nodes(from_id, to_id)
                .map_err(|e| format!("diff failed: {e}"))?;
            (reg_diff, sets_diff)
        }
        _ => {
            return Err(
                "usage: velm diff <file_a> <file_b>\n       velm diff <path> --from <prefix_a> --to <prefix_b>"
                    .to_owned(),
            );
        }
    };

    if diff.is_empty() && set_diff.is_empty() {
        println!("(no differences)");
        return Ok(());
    }

    for (key, entry) in diff {
        match entry {
            DiffEntry::Added(value) => {
                println!("+ {key} = {}", format_value(&value));
            }
            DiffEntry::Removed(value) => {
                println!("- {key} = {}", format_value(&value));
            }
            DiffEntry::Changed { before, after } => {
                println!(
                    "~ {key}: {} -> {}",
                    format_value(&before),
                    format_value(&after)
                );
            }
        }
    }

    for (key, entry) in set_diff {
        for elem in entry.added {
            println!("+ set {key} += {}", format_value(&elem));
        }
        for elem in entry.removed {
            println!("- set {key} -= {}", format_value(&elem));
        }
    }

    Ok(())
}

fn cmd_inspect(args: &[OsString]) -> Result<(), String> {
    let pos = parse_positionals_only("inspect", "usage: velm inspect <path>", args, 1)?;
    let path = &pos[0];
    let raw = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    let (doc, _report, checkpoints) =
        decode_and_verify_with_limit(&raw, DEFAULT_MAX_CHUNK_BYTES)
            .map_err(|e| format!("invalid `.velm` file `{}`: {e}", path.display()))?;
    let roots = doc.roots();
    let heads = doc.heads();
    let topo = doc.topo_nodes();

    println!("file: {}", path.display());
    println!("size: {} bytes", raw.len());
    println!("format: v{FORMAT_VERSION}");
    println!(
        "nodes: {} (roots: {}, heads: {})",
        doc.len(),
        roots.len(),
        heads.len()
    );
    println!("checkpoints: {}", checkpoints.len());
    if let Some(latest) = checkpoints.last() {
        let cp_heads = format_short_heads(&latest.heads);
        println!(
            "latest checkpoint: nodes={}, max_lamport={}, keys={}, sets={}, heads=[{cp_heads}]",
            latest.node_count,
            latest.max_lamport,
            latest.registers.len(),
            latest.sets.len()
        );
    }

    println!("roots:");
    for root in &roots {
        println!("  {root}");
    }

    println!("heads:");
    for head in &heads {
        println!("  {head}");
    }

    println!("history (topological):");
    for (node_id, node) in topo {
        let id_hex = node_id.to_string();
        let actor_hex = node.actor_id.to_string();
        println!(
            "  lamport={} node={} actor={} parents={} ops={}",
            node.lamport,
            &id_hex[..12],
            &actor_hex[..12],
            node.parents.len(),
            node.ops.len()
        );
    }

    Ok(())
}

fn cmd_checkpoint(args: &[OsString]) -> Result<(), String> {
    let pos = parse_positionals_only("checkpoint", "usage: velm checkpoint <path>", args, 1)?;
    let path = &pos[0];
    let doc = load_doc(path)?;
    let bytes = doc
        .to_bytes_with_checkpoint()
        .map_err(|e| format!("failed to encode checkpoint for `{}`: {e}", path.display()))?;
    write_file_atomic(path, &bytes)?;

    let active_keys = doc.materialize().len();
    let active_sets = doc.materialize_sets().len();
    println!(
        "checkpointed {}: {} bytes, {} nodes, {} heads, {} keys, {} sets",
        path.display(),
        bytes.len(),
        doc.len(),
        doc.heads().len(),
        active_keys,
        active_sets
    );
    Ok(())
}

fn cmd_verify(args: &[OsString]) -> Result<(), String> {
    let mut positionals: Vec<PathBuf> = Vec::new();
    let mut max_chunk_bytes: Option<u32> = None;
    let mut end_of_opts = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !end_of_opts && let Some(s) = arg.to_str() {
            match s {
                "--" => {
                    end_of_opts = true;
                    i += 1;
                    continue;
                }
                "--max-chunk-bytes" => {
                    let raw = take_option_str(args, &mut i, "--max-chunk-bytes")?;
                    let parsed = raw.parse::<u32>().map_err(|_| {
                        format!("invalid --max-chunk-bytes value `{raw}` (expected integer >= 1)")
                    })?;
                    if parsed == 0 {
                        return Err("invalid --max-chunk-bytes value `0` (must be >= 1)".to_owned());
                    }
                    set_once(&mut max_chunk_bytes, parsed, "--max-chunk-bytes")?;
                    i += 1;
                    continue;
                }
                other if other.starts_with("--") => {
                    return Err(format!("unknown option `{other}` for `verify`"));
                }
                _ => {}
            }
        }
        positionals.push(PathBuf::from(arg));
        i += 1;
    }

    if positionals.len() != 1 {
        return Err("usage: velm verify <path> [--max-chunk-bytes <n>]".to_owned());
    }

    let path = &positionals[0];
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    let report = match max_chunk_bytes {
        Some(limit) => verify_velm_bytes_with_limit(&bytes, limit),
        None => verify_velm_bytes(&bytes),
    }
    .map_err(|e| format!("verification failed for `{}`: {e}", path.display()))?;

    println!("status: OK");
    println!("file: {}", path.display());
    println!("size: {} bytes", report.byte_len);
    println!(
        "format: v{} (flags: {:#04x})",
        report.header.version, report.header.flags
    );
    println!(
        "chunks: {} (unique nodes: {}, duplicates: {})",
        report.chunk_count, report.unique_node_count, report.duplicate_node_count
    );
    println!(
        "ops: {}, active keys: {}, max lamport: {}",
        report.total_ops, report.active_key_count, report.max_lamport
    );
    println!(
        "roots: {}, heads: {}",
        report.roots.len(),
        report.heads.len()
    );
    println!("checkpoints: {}", report.checkpoint_count);
    let cp_heads = match &report.latest_checkpoint_heads {
        None => "none".to_owned(),
        Some(heads) => format_short_heads(heads),
    };
    println!("latest checkpoint heads: {cp_heads}");
    Ok(())
}

fn format_short_heads(heads: &[NodeHash]) -> String {
    if heads.is_empty() {
        return "(empty)".to_owned();
    }
    heads
        .iter()
        .map(|h| h.to_string()[..12].to_owned())
        .collect::<Vec<_>>()
        .join(", ")
}

fn cmd_merge(args: &[OsString]) -> Result<(), String> {
    let mut positionals: Vec<PathBuf> = Vec::new();
    let mut output: Option<PathBuf> = None;
    let mut end_of_opts = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !end_of_opts && let Some(s) = arg.to_str() {
            match s {
                "--" => {
                    end_of_opts = true;
                    i += 1;
                    continue;
                }
                "-o" => {
                    let out_path = take_option_path(args, &mut i, "-o")?;
                    set_once(&mut output, out_path, "-o")?;
                    i += 1;
                    continue;
                }
                other if other.starts_with("--") => {
                    return Err(format!("unknown option `{other}` for `merge`"));
                }
                _ => {}
            }
        }
        positionals.push(PathBuf::from(arg));
        i += 1;
    }

    let Some(output_path) = output else {
        return Err("usage: velm merge <file_a> <file_b> -o <output>".to_owned());
    };
    if positionals.len() != 2 {
        return Err("usage: velm merge <file_a> <file_b> -o <output>".to_owned());
    }

    let doc_a = load_doc(&positionals[0])?;
    let doc_b = load_doc(&positionals[1])?;
    let merged = doc_a
        .merge(&doc_b)
        .map_err(|e| format!("merge failed: {e}"))?;
    save_doc(&output_path, &merged)?;

    let active_keys = merged.materialize().len();
    let active_sets = merged.materialize_sets().len();
    println!(
        "merged into {}: {} nodes, {} heads, {} keys, {} sets",
        output_path.display(),
        merged.len(),
        merged.heads().len(),
        active_keys,
        active_sets
    );
    Ok(())
}

fn load_doc(path: &Path) -> Result<VelmDoc, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    VelmDoc::from_bytes(&bytes)
        .map_err(|e| format!("invalid `.velm` file `{}`: {e}", path.display()))
}

fn save_doc(path: &Path, doc: &VelmDoc) -> Result<(), String> {
    let bytes = doc
        .to_bytes()
        .map_err(|e| format!("failed to encode document: {e}"))?;
    write_file_atomic(path, &bytes)
}

fn write_file_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    if !parent.is_dir() {
        return Err(format!(
            "parent directory does not exist: `{}`",
            parent.display()
        ));
    }

    let file_name = path
        .file_name()
        .ok_or_else(|| format!("target path has no file name: `{}`", path.display()))?
        .to_string_lossy();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(
        ".{file_name}.velm.tmp.{}.{nanos}.{seq}",
        std::process::id()
    ));

    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp_path)
        .map_err(|e| {
            format!(
                "failed to create temporary file `{}`: {e}",
                tmp_path.display()
            )
        })?;

    let write_res = file.write_all(data).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to write temporary file `{}`: {e}",
            tmp_path.display()
        ));
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to replace `{}` atomically: {e}",
            path.display()
        ));
    }

    Ok(())
}

fn parse_value(value_type: &str, raw: Option<&str>) -> Result<Value, String> {
    match value_type {
        "string" => {
            let s = raw.ok_or_else(|| "missing <value> for `--type string`".to_owned())?;
            Ok(Value::Utf8String(s.to_owned()))
        }
        "i64" => {
            let s = raw.ok_or_else(|| "missing <value> for `--type i64`".to_owned())?;
            let n = s
                .parse::<i64>()
                .map_err(|_| format!("invalid i64 value `{s}`"))?;
            Ok(Value::I64(n))
        }
        "bool" => {
            let s = raw.ok_or_else(|| "missing <value> for `--type bool`".to_owned())?;
            match s {
                "true" => Ok(Value::Bool(true)),
                "false" => Ok(Value::Bool(false)),
                other => Err(format!(
                    "invalid bool value `{other}` (expected `true` or `false`)"
                )),
            }
        }
        "null" => match raw {
            None | Some("null") => Ok(Value::Null),
            Some(other) => Err(format!(
                "invalid value `{other}` for `--type null` (omit value or pass `null`)"
            )),
        },
        "hex" => {
            let s = raw.ok_or_else(|| "missing <value> for `--type hex`".to_owned())?;
            let bytes = decode_hex(s)?;
            Ok(Value::Bytes(bytes))
        }
        other => Err(format!(
            "unknown value type `{other}` (expected string, i64, bool, null, or hex)"
        )),
    }
}

fn format_value(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::I64(n) => n.to_string(),
        Value::Utf8String(s) => format!("{s:?}"),
        Value::Bytes(bytes) => {
            let mut out = String::with_capacity(2 + bytes.len() * 2);
            out.push_str("0x");
            for byte in bytes {
                use std::fmt::Write;
                let _ = write!(&mut out, "{byte:02x}");
            }
            out
        }
    }
}

fn decode_hex(input: &str) -> Result<Vec<u8>, String> {
    let raw = input.as_bytes();
    if !raw.len().is_multiple_of(2) {
        return Err(format!("hex string must have even length: `{input}`"));
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    for pair in raw.as_chunks::<2>().0 {
        let hi =
            hex_nibble(pair[0]).ok_or_else(|| format!("invalid hex character in `{input}`"))?;
        let lo =
            hex_nibble(pair[1]).ok_or_else(|| format!("invalid hex character in `{input}`"))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn resolve_actor(actor_arg: Option<&str>, path: &Path) -> Result<ActorId, String> {
    match actor_arg {
        Some(hex) => parse_actor_id(hex),
        None => Ok(default_actor_id(path)),
    }
}

fn parse_actor_id(hex: &str) -> Result<ActorId, String> {
    if hex.len() != 32 {
        return Err(format!(
            "invalid --actor `{hex}`: expected exactly 32 hex characters (16 bytes)"
        ));
    }
    let bytes = decode_hex(hex).map_err(|_| {
        format!("invalid --actor `{hex}`: expected 32 valid hexadecimal characters")
    })?;
    let arr: [u8; 16] = bytes
        .try_into()
        .map_err(|_| "invalid --actor length".to_owned())?;
    Ok(ActorId::new(arr))
}

fn default_actor_id(path: &Path) -> ActorId {
    let pid = std::process::id().to_le_bytes();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .to_le_bytes();
    let path_bytes = path.as_os_str().as_encoded_bytes();

    let mut seed = Vec::with_capacity(pid.len() + nanos.len() + path_bytes.len());
    seed.extend_from_slice(&pid);
    seed.extend_from_slice(&nanos);
    seed.extend_from_slice(path_bytes);

    let digest = sha256(&seed);
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    if bytes == [0u8; 16] {
        bytes[0] = 1;
    }
    ActorId::new(bytes)
}
