//! Where text stops being JSON, and why, in the words of MySQL's 3140
//! (`Invalid JSON text: "Invalid value." at position 5 ...`), which are those
//! of the parser it uses.

type Scan = Result<(), (&'static str, usize)>;

const INVALID: &str = "Invalid value.";

/// What is wrong with `text`, and at which byte.
pub(crate) fn of(text: &str) -> (&'static str, usize) {
    let mut scan = Scanner {
        bytes: text.as_bytes(),
        at: 0,
    };
    match scan.document() {
        Err(found) => found,
        // Read here but not by `json::parse`, which limits the depth.
        Ok(()) => (INVALID, scan.at),
    }
}

struct Scanner<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Scanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn take(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.at += usize::from(found);
        found
    }

    fn fail(&self, why: &'static str) -> Scan {
        Err((why, self.at))
    }

    fn document(&mut self) -> Scan {
        self.space();
        if self.peek().is_none() {
            return self.fail("The document is empty.");
        }
        self.value()?;
        self.space();
        match self.peek() {
            None => Ok(()),
            Some(_) => self.fail("The document root must not be followed by other values."),
        }
    }

    /// One value. Nesting is a list of the open brackets, not recursion: the
    /// text may be nested as deep as it is long.
    fn value(&mut self) -> Scan {
        let mut open: Vec<u8> = Vec::new();
        loop {
            // A value starts here.
            self.space();
            match self.peek() {
                Some(b'[') => {
                    self.at += 1;
                    self.space();
                    if !self.take(b']') {
                        open.push(b']');
                        continue;
                    }
                }
                Some(b'{') => {
                    self.at += 1;
                    self.space();
                    if !self.take(b'}') {
                        self.member()?;
                        open.push(b'}');
                        continue;
                    }
                }
                Some(b'"') => self.string()?,
                Some(b't') => self.word(b"true")?,
                Some(b'f') => self.word(b"false")?,
                Some(b'n') => self.word(b"null")?,
                _ => self.number()?,
            }
            // It has ended: so may what it is in.
            loop {
                let Some(close) = open.last().copied() else {
                    return Ok(());
                };
                self.space();
                if self.take(close) {
                    open.pop();
                    continue;
                }
                let more = self.take(b',');
                match (close, more) {
                    (b'}', true) => {
                        self.space();
                        self.member()?;
                    }
                    (b'}', false) => {
                        return self.fail("Missing a comma or '}' after an object member.")
                    }
                    (_, true) => {}
                    (_, false) => {
                        return self.fail("Missing a comma or ']' after an array element.")
                    }
                }
                break;
            }
        }
    }

    /// A member's name and colon.
    fn member(&mut self) -> Scan {
        if self.peek() != Some(b'"') {
            return self.fail("Missing a name for object member.");
        }
        self.string()?;
        self.space();
        match self.take(b':') {
            true => Ok(()),
            false => self.fail("Missing a colon after a name of object member."),
        }
    }

    fn word(&mut self, word: &[u8]) -> Scan {
        for byte in word {
            if !self.take(*byte) {
                return self.fail(INVALID);
            }
        }
        Ok(())
    }

    fn digits(&mut self) -> bool {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        self.at > start
    }

    fn number(&mut self) -> Scan {
        let start = self.at;
        self.take(b'-');
        if !self.take(b'0') && !self.digits() {
            return self.fail(INVALID);
        }
        if self.take(b'.') && !self.digits() {
            return self.fail("Miss fraction part in number.");
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if !self.digits() {
                return self.fail("Miss exponent in number.");
            }
        }
        let number = std::str::from_utf8(&self.bytes[start..self.at])
            .ok()
            .and_then(|text| text.parse::<f64>().ok());
        match number {
            Some(number) if number.is_finite() => Ok(()),
            _ => Err(("Number too big to be stored in double.", start)),
        }
    }

    fn hex4(&self, at: usize) -> Option<u32> {
        let digits = std::str::from_utf8(self.bytes.get(at..at + 4)?).ok()?;
        digits
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
            .then(|| u32::from_str_radix(digits, 16).ok())?
    }

    fn string(&mut self) -> Scan {
        self.at += 1;
        loop {
            match self.peek() {
                None => return self.fail("Missing a closing quotation mark in string."),
                Some(b'"') => {
                    self.at += 1;
                    return Ok(());
                }
                Some(b'\\') => match self.bytes.get(self.at + 1) {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => self.at += 2,
                    Some(b'u') => {
                        let Some(unit) = self.hex4(self.at + 2) else {
                            return self.fail("Incorrect hex digit after \\u escape in string.");
                        };
                        let mut length = 6;
                        if (0xD800..0xE000).contains(&unit) {
                            let low = (self.bytes.get(self.at + 6..self.at + 8)
                                == Some(b"\\u".as_slice()))
                            .then(|| self.hex4(self.at + 8))
                            .flatten();
                            let paired =
                                unit < 0xDC00 && low.is_some_and(|l| (0xDC00..0xE000).contains(&l));
                            if !paired {
                                return self.fail("The surrogate pair in string is invalid.");
                            }
                            length = 12;
                        }
                        self.at += length;
                    }
                    _ => return self.fail("Invalid escape character in string."),
                },
                // A control character has to be escaped.
                Some(0..=0x1f) => return self.fail("Invalid encoding in string."),
                Some(_) => self.at += 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::of;

    /// Measured against MySQL 8.4.
    #[test]
    fn says_what_mysql_says() {
        for (text, why, at) in [
            ("", "The document is empty.", 0),
            ("   ", "The document is empty.", 3),
            ("{", "Missing a name for object member.", 1),
            ("{\"a\":1,}", "Missing a name for object member.", 7),
            (
                "{\"a\" 1}",
                "Missing a colon after a name of object member.",
                5,
            ),
            (
                "{\"a\":1 \"b\":2}",
                "Missing a comma or '}' after an object member.",
                7,
            ),
            ("[1,]", "Invalid value.", 3),
            ("[1 2]", "Missing a comma or ']' after an array element.", 3),
            ("[[1,2],[3,,4]]", "Invalid value.", 10),
            ("\"abc", "Missing a closing quotation mark in string.", 4),
            ("\"a\\x\"", "Invalid escape character in string.", 2),
            (
                "\"\\u12\"",
                "Incorrect hex digit after \\u escape in string.",
                1,
            ),
            ("\"\\ud800\"", "The surrogate pair in string is invalid.", 1),
            ("1.", "Miss fraction part in number.", 2),
            ("1e", "Miss exponent in number.", 2),
            (
                "01",
                "The document root must not be followed by other values.",
                1,
            ),
            ("+1", "Invalid value.", 0),
            ("tru", "Invalid value.", 3),
            ("1e500", "Number too big to be stored in double.", 0),
            ("{\"æ\":}", "Invalid value.", 6),
            ("{\"a\":[1,{\"b\":tru}]}", "Invalid value.", 16),
        ] {
            assert_eq!(of(text), (why, at), "{text}");
        }
        let deep = "[".repeat(100_000);
        assert_eq!(of(&deep), ("Invalid value.", 100_000));
    }
}
