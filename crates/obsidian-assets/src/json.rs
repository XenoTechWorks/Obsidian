//! Bedrock's JSON dialect: standard JSON plus `//` and `/* */` comments and
//! trailing commas, which vanilla files use.

/// Parses lenient Bedrock JSON.
pub fn parse(text: &str) -> serde_json::Result<serde_json::Value> {
    serde_json::from_str(&clean(text))
}

/// Removes comments, then trailing commas, never touching string contents.
pub fn clean(text: &str) -> String {
    strip_trailing_commas(&strip_comments(text.as_bytes()))
}

/// Copies a string literal starting at `b[i] == '"'`; returns the index after it.
fn copy_string(b: &[u8], mut i: usize, out: &mut Vec<u8>) -> usize {
    let start = i;
    i += 1;
    while i < b.len() && b[i] != b'"' {
        i += if b[i] == b'\\' { 2 } else { 1 };
    }
    i = (i + 1).min(b.len());
    out.extend_from_slice(&b[start..i]);
    i
}

fn strip_comments(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => i = copy_string(b, i, &mut out),
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(b.len());
                out.push(b' ');
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn strip_trailing_commas(b: &[u8]) -> String {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => i = copy_string(b, i, &mut out),
            b',' => {
                let next = b[i + 1..].iter().find(|c| !c.is_ascii_whitespace());
                if !matches!(next, Some(b'}') | Some(b']')) {
                    out.push(b',');
                }
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    // Only ASCII bytes were removed, so this stays valid UTF-8.
    String::from_utf8(out).expect("cleaning preserves UTF-8")
}

#[cfg(test)]
mod tests {
    #[test]
    fn comments_and_trailing_commas() {
        let v = super::parse("{ \"a\": \"//not a comment, }\", // real\n \"b\": [1, 2,], /* x */ }").unwrap();
        assert_eq!(v["a"], "//not a comment, }");
        assert_eq!(v["b"][1], 2);
    }
}
