use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use velm_core::{
    DEFAULT_MAX_CHUNK_BYTES, NodeHash, Value, VelmDoc, decode_and_verify_with_limit, sha256,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Json {
    Null,
    Bool(bool),
    Number(String),
    Str(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

impl Json {
    fn as_obj(&self) -> &BTreeMap<String, Json> {
        match self {
            Self::Object(map) => map,
            other => panic!("expected JSON object, got {other:?}"),
        }
    }

    fn as_arr(&self) -> &[Json] {
        match self {
            Self::Array(items) => items,
            other => panic!("expected JSON array, got {other:?}"),
        }
    }

    fn as_str(&self) -> &str {
        match self {
            Self::Str(s) => s,
            other => panic!("expected JSON string, got {other:?}"),
        }
    }

    fn as_bool(&self) -> bool {
        match self {
            Self::Bool(b) => *b,
            other => panic!("expected JSON bool, got {other:?}"),
        }
    }

    fn as_u64(&self) -> u64 {
        match self {
            Self::Number(n) => n.parse::<u64>().expect("valid u64 JSON number"),
            other => panic!("expected JSON number, got {other:?}"),
        }
    }

    fn as_usize(&self) -> usize {
        usize::try_from(self.as_u64()).expect("JSON number fits in usize")
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn parse(input: &'a str) -> Json {
        let mut p = Self {
            bytes: input.as_bytes(),
            pos: 0,
        };
        let value = p.parse_value();
        p.skip_ws();
        assert_eq!(p.pos, p.bytes.len(), "trailing characters in JSON");
        value
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\n' | b'\r' | b'\t') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, expected: u8) {
        let got = self.bytes.get(self.pos).copied();
        assert_eq!(got, Some(expected), "unexpected JSON byte at {}", self.pos);
        self.pos += 1;
    }

    fn parse_value(&mut self) -> Json {
        self.skip_ws();
        match self.peek().expect("unexpected EOF in JSON") {
            b'"' => Json::Str(self.parse_string()),
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b't' => {
                self.expect_literal(b"true");
                Json::Bool(true)
            }
            b'f' => {
                self.expect_literal(b"false");
                Json::Bool(false)
            }
            b'n' => {
                self.expect_literal(b"null");
                Json::Null
            }
            b'-' | b'0'..=b'9' => self.parse_number(),
            other => panic!("unexpected JSON byte {other:#04x} at {}", self.pos),
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) {
        let end = self.pos + lit.len();
        assert_eq!(
            self.bytes.get(self.pos..end),
            Some(lit),
            "expected literal {:?} at {}",
            std::str::from_utf8(lit),
            self.pos
        );
        self.pos = end;
    }

    fn parse_number(&mut self) -> Json {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).expect("ascii number");
        Json::Number(s.to_owned())
    }

    fn parse_string(&mut self) -> String {
        self.expect(b'"');
        let mut out = String::new();
        loop {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return out,
                b'\\' => {
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .expect("unicode escape hex");
                            self.pos += 4;
                            let code = u32::from_str_radix(hex, 16).expect("valid \\uXXXX hex");
                            let ch = char::from_u32(code).expect("valid unicode scalar");
                            out.push(ch);
                        }
                        other => panic!("unsupported JSON escape \\{}", other as char),
                    }
                }
                c if c < 0x80 => out.push(c as char),
                _ => {
                    // Multibyte UTF-8 sequence starting at self.pos - 1.
                    let start = self.pos - 1;
                    let width = if b & 0xE0 == 0xC0 {
                        2
                    } else if b & 0xF0 == 0xE0 {
                        3
                    } else if b & 0xF8 == 0xF0 {
                        4
                    } else {
                        panic!("invalid UTF-8 lead byte {b:#04x}");
                    };
                    let end = start + width;
                    let s = std::str::from_utf8(&self.bytes[start..end]).expect("valid utf8");
                    out.push_str(s);
                    self.pos = end;
                }
            }
        }
    }

    fn parse_array(&mut self) -> Json {
        self.expect(b'[');
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Json::Array(items);
        }
        loop {
            items.push(self.parse_value());
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Json::Array(items);
                }
                other => panic!("expected ',' or ']' in array, got {other:?}"),
            }
        }
    }

    fn parse_object(&mut self) -> Json {
        self.expect(b'{');
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Json::Object(map);
        }
        loop {
            self.skip_ws();
            let key = self.parse_string();
            self.skip_ws();
            self.expect(b':');
            let value = self.parse_value();
            assert!(map.insert(key, value).is_none(), "duplicate JSON key");
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Json::Object(map);
                }
                other => panic!("expected ',' or '}}' in object, got {other:?}"),
            }
        }
    }
}

fn vectors_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("spec")
        .join("vectors")
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn decode_hex(hex: &str) -> Vec<u8> {
    assert!(hex.len().is_multiple_of(2));
    let mut out = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair).expect("ascii hex");
        out.push(u8::from_str_radix(s, 16).expect("valid hex byte"));
    }
    out
}

fn parse_hash(hex: &str) -> NodeHash {
    let bytes = decode_hex(hex);
    let arr: [u8; 32] = bytes.try_into().expect("32-byte hash");
    NodeHash::new(arr)
}

fn parse_hash_list(json: &Json) -> Vec<NodeHash> {
    json.as_arr()
        .iter()
        .map(|item| parse_hash(item.as_str()))
        .collect()
}

fn parse_typed_value(json: &Json) -> Value {
    let obj = json.as_obj();
    match obj.get("type").expect("value type").as_str() {
        "null" => Value::Null,
        "bool" => Value::Bool(obj.get("value").expect("bool value").as_bool()),
        "i64" => Value::I64(
            obj.get("value")
                .expect("i64 string")
                .as_str()
                .parse::<i64>()
                .expect("valid i64"),
        ),
        "bytes" => Value::Bytes(decode_hex(obj.get("hex").expect("hex string").as_str())),
        "string" => Value::Utf8String(obj.get("value").expect("string value").as_str().to_owned()),
        other => panic!("unknown typed value tag `{other}`"),
    }
}

#[test]
fn conformance_vectors_match_manifest() {
    let root = vectors_root();
    let manifest_text = fs::read_to_string(root.join("manifest.json")).expect("read manifest.json");
    let manifest = JsonParser::parse(&manifest_text);
    let top = manifest.as_obj();

    assert_eq!(top.get("format_version").unwrap().as_u64(), 1);
    assert_eq!(top.get("spec").unwrap().as_str(), "v0.1-alpha");

    let valid_entries = top.get("valid").unwrap().as_arr();
    let invalid_entries = top.get("invalid").unwrap().as_arr();
    assert_eq!(valid_entries.len(), 9, "expected 9 valid vectors");
    assert_eq!(invalid_entries.len(), 26, "expected 26 invalid vectors");

    for entry in valid_entries {
        let obj = entry.as_obj();
        let file = obj.get("file").unwrap().as_str();
        let bytes = fs::read(root.join(file)).unwrap_or_else(|e| panic!("read {file}: {e}"));

        assert_eq!(
            hex_lower(&sha256(&bytes)),
            obj.get("sha256").unwrap().as_str(),
            "sha256 mismatch for {file}"
        );
        assert_eq!(
            bytes.len(),
            obj.get("byte_len").unwrap().as_usize(),
            "byte_len mismatch for {file}"
        );

        let (doc, report, _cps) = decode_and_verify_with_limit(&bytes, DEFAULT_MAX_CHUNK_BYTES)
            .unwrap_or_else(|e| panic!("valid vector {file} failed: {e}"));
        assert_eq!(VelmDoc::from_bytes(&bytes).unwrap(), doc, "{file}");

        assert_eq!(
            report.chunk_count,
            obj.get("chunk_count").unwrap().as_usize(),
            "{file}"
        );
        assert_eq!(
            report.unique_node_count,
            obj.get("unique_node_count").unwrap().as_usize(),
            "{file}"
        );
        assert_eq!(
            report.duplicate_node_count,
            obj.get("duplicate_node_count").unwrap().as_usize(),
            "{file}"
        );
        assert_eq!(
            report.total_ops,
            obj.get("total_ops").unwrap().as_usize(),
            "{file}"
        );
        assert_eq!(
            report.max_lamport,
            obj.get("max_lamport").unwrap().as_u64(),
            "{file}"
        );
        assert_eq!(
            report.checkpoint_count,
            obj.get("checkpoint_count").unwrap().as_usize(),
            "{file}"
        );
        assert_eq!(
            report.roots,
            parse_hash_list(obj.get("roots").unwrap()),
            "{file}"
        );
        assert_eq!(
            report.heads,
            parse_hash_list(obj.get("heads").unwrap()),
            "{file}"
        );

        let expected_cp_heads = match obj.get("latest_checkpoint_heads").unwrap() {
            Json::Null => None,
            other => Some(parse_hash_list(other)),
        };
        assert_eq!(report.latest_checkpoint_heads, expected_cp_heads, "{file}");

        let expected_regs: BTreeMap<String, Value> = obj
            .get("registers")
            .unwrap()
            .as_obj()
            .iter()
            .map(|(k, v)| (k.clone(), parse_typed_value(v)))
            .collect();
        assert_eq!(
            doc.materialize(),
            expected_regs,
            "registers mismatch for {file}"
        );

        let expected_sets: BTreeMap<String, BTreeSet<Value>> = obj
            .get("sets")
            .unwrap()
            .as_obj()
            .iter()
            .map(|(k, v)| {
                let elems: Vec<Value> = v.as_arr().iter().map(parse_typed_value).collect();
                for pair in elems.windows(2) {
                    assert!(
                        pair[0] < pair[1],
                        "manifest set `{k}` in {file} not strictly sorted"
                    );
                }
                (k.clone(), elems.into_iter().collect())
            })
            .collect();
        assert_eq!(
            doc.materialize_sets(),
            expected_sets,
            "sets mismatch for {file}"
        );
    }

    for entry in invalid_entries {
        let obj = entry.as_obj();
        let file = obj.get("file").unwrap().as_str();
        let expected_err = obj.get("expected_rust_error").unwrap().as_str();
        let strict = obj.get("strict_precedence").unwrap().as_bool();
        let bytes = fs::read(root.join(file)).unwrap_or_else(|e| panic!("read {file}: {e}"));

        assert_eq!(
            hex_lower(&sha256(&bytes)),
            obj.get("sha256").unwrap().as_str(),
            "sha256 mismatch for {file}"
        );
        assert_eq!(
            bytes.len(),
            obj.get("byte_len").unwrap().as_usize(),
            "byte_len mismatch for {file}"
        );

        let err = decode_and_verify_with_limit(&bytes, DEFAULT_MAX_CHUNK_BYTES)
            .expect_err(&format!("invalid vector {file} unexpectedly passed verify"));
        let err_debug = format!("{err:?}");
        assert!(
            err_debug.contains(expected_err),
            "invalid vector {file}: expected `{expected_err}`, got `{err_debug}`"
        );

        let from_bytes_err = VelmDoc::from_bytes(&bytes).expect_err(&format!(
            "invalid vector {file} unexpectedly passed from_bytes"
        ));
        if strict {
            assert!(
                format!("{from_bytes_err:?}").contains(expected_err),
                "strict_precedence vector {file}: from_bytes returned `{from_bytes_err:?}`, expected `{expected_err}`"
            );
        }
    }
}
