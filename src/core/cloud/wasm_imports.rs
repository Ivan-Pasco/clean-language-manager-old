//! Reads the names a compiled module imports, so `cleen deploy` can tell
//! from the compiler's output (never from `.cln` source) which plugins an
//! app uses and whether it needs a database.

/// Field names of every import in a WebAssembly binary (any module name).
pub fn imported_names(bytes: &[u8]) -> Result<Vec<String>, String> {
    let mut r = Reader { bytes, pos: 0 };
    if r.take(4)? != b"\0asm" {
        return Err("not a WebAssembly module".into());
    }
    r.take(4)?; // version
    let mut names = Vec::new();
    while r.pos < bytes.len() {
        let id = r.byte()?;
        let size = r.leb()? as usize;
        let end = r.pos.checked_add(size).ok_or("section too large")?;
        if end > bytes.len() {
            return Err("section runs past the end".into());
        }
        if id == 2 {
            let mut s = Reader {
                bytes: &bytes[..end],
                pos: r.pos,
            };
            let count = s.leb()?;
            for _ in 0..count {
                let _module = s.name()?;
                let field = s.name()?;
                s.skip_desc()?;
                names.push(field);
            }
            return Ok(names);
        }
        r.pos = end;
    }
    Ok(names)
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, String> {
        let b = *self.bytes.get(self.pos).ok_or("unexpected end")?;
        self.pos += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).ok_or("too long")?;
        let slice = self.bytes.get(self.pos..end).ok_or("unexpected end")?;
        self.pos = end;
        Ok(slice)
    }

    fn leb(&mut self) -> Result<u64, String> {
        let mut result = 0u64;
        let mut shift = 0;
        loop {
            let b = self.byte()?;
            if shift < 64 {
                result |= u64::from(b & 0x7f) << shift;
            }
            if b & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift > 70 {
                return Err("bad number".into());
            }
        }
    }

    fn name(&mut self) -> Result<String, String> {
        let len = self.leb()? as usize;
        Ok(String::from_utf8_lossy(self.take(len)?).into_owned())
    }

    fn limits(&mut self) -> Result<(), String> {
        let flags = self.byte()?;
        self.leb()?;
        if flags & 0x01 != 0 {
            self.leb()?;
        }
        Ok(())
    }

    fn skip_desc(&mut self) -> Result<(), String> {
        match self.byte()? {
            0x00 => {
                self.leb()?;
            }
            0x01 => {
                self.ref_type()?;
                self.limits()?;
            }
            0x02 => self.limits()?,
            0x03 => {
                self.val_type()?;
                self.byte()?;
            }
            0x04 => {
                self.byte()?;
                self.leb()?;
            }
            other => return Err(format!("unknown import kind {other}")),
        }
        Ok(())
    }

    fn ref_type(&mut self) -> Result<(), String> {
        match self.byte()? {
            0x63 | 0x64 => {
                // (ref null? heaptype): heap type is a signed LEB
                self.leb()?;
            }
            _ => {}
        }
        Ok(())
    }

    fn val_type(&mut self) -> Result<(), String> {
        self.ref_type()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &str) -> Vec<u8> {
        let mut v = vec![s.len() as u8];
        v.extend_from_slice(s.as_bytes());
        v
    }

    #[test]
    fn reads_function_memory_and_global_imports() {
        let mut section = vec![3u8];
        section.extend(name("env"));
        section.extend(name("_db_query"));
        section.extend([0x00, 0x05]);
        section.extend(name("env"));
        section.extend(name("memory"));
        section.extend([0x02, 0x01, 0x01, 0x10]);
        section.extend(name("env"));
        section.extend(name("g"));
        section.extend([0x03, 0x7f, 0x00]);

        let mut module = b"\0asm\x01\0\0\0".to_vec();
        module.extend([0x01, 0x01, 0x00]); // an empty type section first
        module.push(0x02);
        module.push(section.len() as u8);
        module.extend(section);
        assert_eq!(
            imported_names(&module).unwrap(),
            vec!["_db_query", "memory", "g"]
        );
    }

    #[test]
    fn rejects_other_files() {
        assert!(imported_names(b"hello").is_err());
        assert_eq!(
            imported_names(b"\0asm\x01\0\0\0").unwrap(),
            Vec::<String>::new()
        );
    }
}
