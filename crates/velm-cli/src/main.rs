use std::env;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use velm_core::{ActorId, FORMAT_VERSION, Op, Value, VelmDoc, sha256};

const VERSION_BANNER: &str = "velm 0.1.0-dev";

fn usage() -> String {
    format!(
        "\
{VERSION_BANNER} (format v{FORMAT_VERSION})

Usage:
  velm-cli create <path>
  velm-cli set <path> <key> [<value>] [--type string|i64|bool|null|hex] [--actor <32-hex-chars>]
  velm-cli del <path> <key> [--actor <32-hex-chars>]
  velm-cli show <path>
  velm-cli inspect <path>
  velm-cli merge <file_a> <file_b> -o <output>

Options:
  -h, --help      Print this help message
  -V, --version   Print version information

Notes:
  - Default value type for `set` is `string`.
  - For `--type null`, `<value>` may be omitted or set to `null`.
  - `--actor` accepts exactly 32 hex characters (16 bytes); if omitted, an ActorId is derived automatically.
"
    )
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Err(err) = run(&args) {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(first) = args.first() else {
        print!("{}", usage());
        return Ok(());
    };

    match first.as_str() {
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
        "show" => cmd_show(&args[1..]),
        "inspect" => cmd_inspect(&args[1..]),
        "merge" => cmd_merge(&args[1..]),
        other => Err(format!(
            "unknown command `{other}` (run with --help for usage)"
        )),
    }
}

fn cmd_create(args: &[String]) -> Result<(), String> {
    if args.len() != 1 {
        return Err("usage: velm-cli create <path>".to_owned());
    }
    let path = &args[0];
    let bytes = VelmDoc::new()
        .to_bytes()
        .map_err(|e| format!("failed to encode empty document: {e}"))?;

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| {
            if e.kind() == ErrorKind::AlreadyExists {
                format!("file already exists: {path}")
            } else {
                format!("failed to create `{path}`: {e}")
            }
        })?;
    file.write_all(&bytes)
        .map_err(|e| format!("failed to write `{path}`: {e}"))?;
    Ok(())
}

fn cmd_set(args: &[String]) -> Result<(), String> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut value_type = "string";
    let mut actor_arg: Option<&str> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--type" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "missing value after --type".to_owned())?;
                value_type = v.as_str();
            }
            "--actor" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "missing value after --actor".to_owned())?;
                actor_arg = Some(v.as_str());
            }
            s if s.starts_with("--") => {
                return Err(format!("unknown option `{s}` for `set`"));
            }
            s => positionals.push(s),
        }
        i += 1;
    }

    if positionals.len() < 2 || positionals.len() > 3 {
        return Err(
            "usage: velm-cli set <path> <key> [<value>] [--type string|i64|bool|null|hex] [--actor <32-hex-chars>]"
                .to_owned(),
        );
    }

    let path = positionals[0];
    let key = positionals[1].to_owned();
    let raw_value = positionals.get(2).copied();
    let value = parse_value(value_type, raw_value)?;
    let actor = resolve_actor(actor_arg, path)?;

    let mut doc = load_doc(path)?;
    let node_id = doc
        .commit_ops(actor, vec![Op::SetRegister { key, value }])
        .map_err(|e| format!("failed to commit set operation: {e}"))?;
    save_doc(path, &doc)?;
    println!("{node_id}");
    Ok(())
}

fn cmd_del(args: &[String]) -> Result<(), String> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut actor_arg: Option<&str> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--actor" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "missing value after --actor".to_owned())?;
                actor_arg = Some(v.as_str());
            }
            s if s.starts_with("--") => {
                return Err(format!("unknown option `{s}` for `del`"));
            }
            s => positionals.push(s),
        }
        i += 1;
    }

    if positionals.len() != 2 {
        return Err("usage: velm-cli del <path> <key> [--actor <32-hex-chars>]".to_owned());
    }

    let path = positionals[0];
    let key = positionals[1].to_owned();
    let actor = resolve_actor(actor_arg, path)?;

    let mut doc = load_doc(path)?;
    let node_id = doc
        .commit_ops(actor, vec![Op::DeleteRegister { key }])
        .map_err(|e| format!("failed to commit delete operation: {e}"))?;
    save_doc(path, &doc)?;
    println!("{node_id}");
    Ok(())
}

fn cmd_show(args: &[String]) -> Result<(), String> {
    if args.len() != 1 {
        return Err("usage: velm-cli show <path>".to_owned());
    }
    let doc = load_doc(&args[0])?;
    let state = doc.materialize();

    if state.is_empty() {
        println!("(empty)");
        return Ok(());
    }

    for (key, value) in state {
        println!("{key} = {}", format_value(&value));
    }
    Ok(())
}

fn cmd_inspect(args: &[String]) -> Result<(), String> {
    if args.len() != 1 {
        return Err("usage: velm-cli inspect <path>".to_owned());
    }
    let path = &args[0];
    let raw = fs::read(path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
    let doc =
        VelmDoc::from_bytes(&raw).map_err(|e| format!("invalid `.velm` file `{path}`: {e}"))?;
    let roots = doc.roots();
    let heads = doc.heads();
    let topo = doc.topo_nodes();

    println!("file: {path}");
    println!("size: {} bytes", raw.len());
    println!("format: v{FORMAT_VERSION}");
    println!(
        "nodes: {} (roots: {}, heads: {})",
        doc.len(),
        roots.len(),
        heads.len()
    );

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

fn cmd_merge(args: &[String]) -> Result<(), String> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut output: Option<&str> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "missing path after -o".to_owned())?;
                output = Some(v.as_str());
            }
            s if s.starts_with("--") => {
                return Err(format!("unknown option `{s}` for `merge`"));
            }
            s => positionals.push(s),
        }
        i += 1;
    }

    let Some(output_path) = output else {
        return Err("usage: velm-cli merge <file_a> <file_b> -o <output>".to_owned());
    };
    if positionals.len() != 2 {
        return Err("usage: velm-cli merge <file_a> <file_b> -o <output>".to_owned());
    }

    let doc_a = load_doc(positionals[0])?;
    let doc_b = load_doc(positionals[1])?;
    let merged = doc_a
        .merge(&doc_b)
        .map_err(|e| format!("merge failed: {e}"))?;
    save_doc(output_path, &merged)?;

    let active_keys = merged.materialize().len();
    println!(
        "merged into {output_path}: {} nodes, {} heads, {} keys",
        merged.len(),
        merged.heads().len(),
        active_keys
    );
    Ok(())
}

fn load_doc(path: &str) -> Result<VelmDoc, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
    VelmDoc::from_bytes(&bytes).map_err(|e| format!("invalid `.velm` file `{path}`: {e}"))
}

fn save_doc(path: &str, doc: &VelmDoc) -> Result<(), String> {
    let bytes = doc
        .to_bytes()
        .map_err(|e| format!("failed to encode document: {e}"))?;
    fs::write(path, bytes).map_err(|e| format!("failed to write `{path}`: {e}"))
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
        let hi = hex_nibble(pair[0]).ok_or_else(|| format!("invalid hex character in `{input}`"))?;
        let lo = hex_nibble(pair[1]).ok_or_else(|| format!("invalid hex character in `{input}`"))?;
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

fn resolve_actor(actor_arg: Option<&str>, path: &str) -> Result<ActorId, String> {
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

fn default_actor_id(path: &str) -> ActorId {
    let pid = std::process::id().to_le_bytes();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .to_le_bytes();

    let mut seed = Vec::with_capacity(pid.len() + nanos.len() + path.len());
    seed.extend_from_slice(&pid);
    seed.extend_from_slice(&nanos);
    seed.extend_from_slice(path.as_bytes());

    let digest = sha256(&seed);
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    if bytes == [0u8; 16] {
        bytes[0] = 1;
    }
    ActorId::new(bytes)
}
