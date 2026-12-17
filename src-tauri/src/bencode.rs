//! A small bencode reader (and the few writers the importer needs). Keeps each value's raw
//! bytes, so a torrent's `info` dictionary can be copied byte for byte (its hash is the
//! torrent's identity).

#[derive(Debug, Clone, PartialEq)]
pub enum Value<'a> {
    Int(i64),
    Bytes(&'a [u8]),
    List(Vec<Node<'a>>),
    /// Keys in file order.
    Dict(Vec<(&'a [u8], Node<'a>)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node<'a> {
    pub value: Value<'a>,
    /// The value exactly as it was encoded.
    pub raw: &'a [u8],
}

const MAX_DEPTH: usize = 64;

pub fn decode(data: &[u8]) -> Result<Node<'_>, String> {
    let mut pos = 0;
    let node = parse(data, &mut pos, 0)?;
    Ok(node)
}

fn parse<'a>(data: &'a [u8], pos: &mut usize, depth: usize) -> Result<Node<'a>, String> {
    if depth > MAX_DEPTH {
        return Err("nested too deeply".into());
    }
    let start = *pos;
    let Some(&c) = data.get(*pos) else { return Err("unexpected end".into()) };
    let value = match c {
        b'i' => {
            let end = find(data, *pos + 1, b'e')?;
            let s = std::str::from_utf8(&data[*pos + 1..end]).map_err(|_| "bad integer")?;
            let n: i64 = s.parse().map_err(|_| format!("bad integer {s:?}"))?;
            *pos = end + 1;
            Value::Int(n)
        }
        b'l' => {
            *pos += 1;
            let mut items = Vec::new();
            loop {
                match data.get(*pos) {
                    Some(b'e') => {
                        *pos += 1;
                        break;
                    }
                    Some(_) => items.push(parse(data, pos, depth + 1)?),
                    None => return Err("unterminated list".into()),
                }
            }
            Value::List(items)
        }
        b'd' => {
            *pos += 1;
            let mut items = Vec::new();
            loop {
                match data.get(*pos) {
                    Some(b'e') => {
                        *pos += 1;
                        break;
                    }
                    Some(b'0'..=b'9') => {
                        let key = bytes(data, pos)?;
                        let v = parse(data, pos, depth + 1)?;
                        items.push((key, v));
                    }
                    Some(_) => return Err("dictionary key isn't a string".into()),
                    None => return Err("unterminated dictionary".into()),
                }
            }
            Value::Dict(items)
        }
        b'0'..=b'9' => Value::Bytes(bytes(data, pos)?),
        _ => return Err(format!("unexpected byte {c:#x} at {start}")),
    };
    Ok(Node { value, raw: &data[start..*pos] })
}

fn find(data: &[u8], from: usize, b: u8) -> Result<usize, String> {
    data.get(from..).and_then(|d| d.iter().position(|x| *x == b)).map(|i| from + i).ok_or_else(|| "unexpected end".into())
}

fn bytes<'a>(data: &'a [u8], pos: &mut usize) -> Result<&'a [u8], String> {
    let colon = find(data, *pos, b':')?;
    let s = std::str::from_utf8(&data[*pos..colon]).map_err(|_| "bad length")?;
    let len: usize = s.parse().map_err(|_| "bad length")?;
    let start = colon + 1;
    let end = start.checked_add(len).filter(|e| *e <= data.len()).ok_or("string runs past the end")?;
    *pos = end;
    Ok(&data[start..end])
}

impl<'a> Node<'a> {
    pub fn get(&self, key: &str) -> Option<&Node<'a>> {
        match &self.value {
            Value::Dict(items) => items.iter().find(|(k, _)| *k == key.as_bytes()).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn int(&self) -> Option<i64> {
        match self.value {
            Value::Int(n) => Some(n),
            _ => None,
        }
    }
    pub fn bytes(&self) -> Option<&'a [u8]> {
        match self.value {
            Value::Bytes(b) => Some(b),
            _ => None,
        }
    }
    /// A string value (lossy UTF-8).
    pub fn str(&self) -> Option<String> {
        self.bytes().map(|b| String::from_utf8_lossy(b).into_owned())
    }
    pub fn list(&self) -> &[Node<'a>] {
        match &self.value {
            Value::List(l) => l,
            _ => &[],
        }
    }
    pub fn get_int(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(|n| n.int())
    }
    pub fn get_str(&self, key: &str) -> Option<String> {
        self.get(key).and_then(|n| n.str())
    }
}

// ---- writing

pub fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(b.len().to_string().as_bytes());
    out.push(b':');
    out.extend_from_slice(b);
}

pub fn put_int(out: &mut Vec<u8>, n: i64) {
    out.push(b'i');
    out.extend_from_slice(n.to_string().as_bytes());
    out.push(b'e');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_values_and_keeps_raw_bytes() {
        let data = b"d4:infod4:name3:abc6:lengthi42ee5:listsl1:ai-7eee";
        let n = decode(data).unwrap();
        let info = n.get("info").unwrap();
        assert_eq!(info.raw, b"d4:name3:abc6:lengthi42ee");
        assert_eq!(info.get_str("name").as_deref(), Some("abc"));
        assert_eq!(info.get_int("length"), Some(42));
        assert_eq!(n.get("lists").unwrap().list().len(), 2);
        assert!(n.get("missing").is_none());
    }

    #[test]
    fn refuses_broken_data() {
        assert!(decode(b"").is_err());
        assert!(decode(b"d3:abc").is_err());
        assert!(decode(b"5:ab").is_err());
        assert!(decode(b"i12").is_err());
        assert!(decode(b"di1ei2ee").is_err(), "integer key");
        let deep = "l".repeat(100) + &"e".repeat(100);
        assert!(decode(deep.as_bytes()).is_err());
    }

    #[test]
    fn writes() {
        let mut out = Vec::new();
        out.push(b'd');
        put_bytes(&mut out, b"a");
        put_int(&mut out, -3);
        out.push(b'e');
        assert_eq!(out, b"d1:ai-3ee");
        assert_eq!(decode(&out).unwrap().get_int("a"), Some(-3));
    }
}
