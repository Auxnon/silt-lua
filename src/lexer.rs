use crate::{
    error::{ErrorTuple, SiltError, TokenCell, TokenTriple},
    token::{Flag, Operator, Token},
};

#[derive(Clone)]
enum Mode {
    Normal,
    Flag,
    #[allow(dead_code)]
    Typer,
    // LookAhead,
}
/// Cloning is cheap (the char iterator borrows `source`), which lets the compiler scan
/// ahead on a copy when a statement's meaning depends on a later token.
#[derive(Clone)]
pub struct Lexer<'c> {
    pub source: &'c str,
    pub iterator: std::iter::Peekable<std::str::Chars<'c>>,
    /// index 0 of our current token, the start of it's string
    pub start_token: usize,
    /// the very end of our code string, or length
    pub end: usize,
    /// the actual character index we're looking at
    pub current: usize,
    /// current line number, for error pos
    pub line_number: usize,
    /// the column index
    pub column: usize,
    /// tracks start character column position of a token, for error pos
    pub column_start: usize,
    /// line the current token starts on (a multi-line token ends on `line_number`)
    pub line_start: usize,
    mode: Mode,
    // ahead_buffer: Vec<TokenOption>,
}

#[allow(dead_code)]
pub type TokenTuple = (Token, TokenCell);
pub type TokenTripleTuple = (Token, TokenTriple);
pub type TokenTripleResult = Result<TokenTripleTuple, ErrorTuple>;
#[allow(dead_code)]
pub type TokenResult = Result<TokenTuple, ErrorTuple>;
pub type TokenOption = Option<TokenTripleResult>;

impl Iterator for Lexer<'_> {
    type Item = TokenTripleResult;

    fn next(&mut self) -> Option<Self::Item> {
        if self.current >= self.end {
            return None;
        }
        match self.mode {
            Mode::Normal => self.step(),
            Mode::Flag => match self.get_flag() {
                Some(r) => Some(r),
                None => {
                    self.mode = Mode::Normal;
                    self.step()
                }
            },
            // Mode::LookAhead => {
            //     if self.ahead_buffer.is_empty() {
            //         self.mode = Mode::Normal;
            //         self.step()
            //     } else {
            //         self.ahead_buffer.remove(0)
            //     }
            // }
            Mode::Typer => self.colon_blow(),
        }
    }
}

impl<'c> Lexer<'c> {
    pub fn new(source: &'c str) -> Self {
        let len = source.len();
        let chars = source.chars().peekable();
        Lexer {
            source,
            start_token: 0,
            column: 0,
            column_start: 0,
            line_start: 1,
            current: 0,
            end: len,
            line_number: 1,
            iterator: chars,
            mode: Mode::Normal,
            // ahead_buffer: Vec::new(),
        }
    }

    fn set_start(&mut self) {
        self.start_token = self.current;
        self.column_start = self.column;
        self.line_start = self.line_number;
    }

    fn eat(&mut self) {
        // `current`/`start_token` are BYTE offsets (they index `source`, a &str,
        // in the slicing below), so advance by the char's UTF-8 width. `column`
        // is a per-line CHARACTER counter for error display. Conflating the two
        // (advancing `current` by 1 per char) desynced them on any multi-byte
        // char, mis-slicing every following token.
        if let Some(c) = self.iterator.next() {
            self.current += c.len_utf8();
            self.column += 1;
        }
    }

    fn eat_out(&mut self) -> Option<char> {
        match self.iterator.next() {
            Some(c) => {
                self.current += c.len_utf8();
                self.column += 1;
                Some(c)
            }
            None => None,
        }
    }

    fn peek(&mut self) -> Option<&char> {
        self.iterator.peek()
    }

    fn _error(&mut self, code: SiltError) -> TokenTripleResult {
        Err(ErrorTuple {
            code,
            // Report the per-line column (matching `_send`), not `start_token`
            // (an absolute byte offset — which read like "everything on one line").
            location: (self.line_start, self.column_start + 1),
            end: Some(self.token_end()),
        })
    }

    fn error(&mut self, code: SiltError) -> TokenOption {
        Some(self._error(code))
    }

    // pub fn get_errors(&mut self) -> Vec<ErrorTuple> {
    //     self.error_list.drain(..).collect()
    // }

    fn _send(&mut self, token: Token) -> TokenTripleResult {
        Ok((
            token,
            TokenTriple::new(
                self.line_start,
                self.column_start + 1,
                self.start_token,
                self.current - self.start_token,
                self.token_end(),
            ),
        ))
    }

    /// Inclusive 1-indexed end of the token just lexed: `column` sits just past its
    /// last character (0-indexed), which is that character's 1-indexed column. A
    /// one-line token ends no earlier than it starts.
    fn token_end(&self) -> TokenCell {
        if self.line_number == self.line_start {
            (self.line_number, self.column.max(self.column_start + 1))
        } else {
            (self.line_number, self.column.max(1))
        }
    }

    fn send(&mut self, token: Token) -> TokenOption {
        // self.tokens.push(token);
        // self.locations.push((self.line, self.column_start + 1)); // add 1 because column_start is 0-indexed
        Some(self._send(token))
    }

    fn eat_send(&mut self, token: Token) -> TokenOption {
        self.eat();
        self.send(token)
    }

    // fn maybe_add(&mut self, token: Option<Token>) {
    //     if let Some(t) = token {
    //         self.tokens.push(t);
    //         self.locations.push((self.line, self.column));
    //     }
    // }

    /// Call after consuming the `\n`: columns on the new line count from 0, so
    /// the first character is column 1. (Resetting before eating the `\n` made
    /// it count as column 1, shifting every column after line 1 right by one.)
    /// Consume to the end of the line, leaving the `\n` for the main loop so a line
    /// comment's token stays on its own line.
    fn eat_to_line_end(&mut self) {
        while let Some(c) = self.peek() {
            if *c == '\n' {
                break;
            }
            self.eat();
        }
    }

    fn new_line(&mut self) {
        self.line_number += 1;
        self.column = 0;
    }

    fn get_sofar(&self) -> String {
        self.source[self.start_token..self.current].to_string()
    }

    fn number(&mut self, prefix_dot: bool) -> TokenOption {
        if prefix_dot {
            self.start_token = self.current - 1;
            self.column_start = self.column - 1;
            self.line_start = self.line_number;
        } else {
            self.set_start();
        }
        let first = self.peek().copied();
        self.eat();
        if !prefix_dot && first == Some('0') && matches!(self.peek(), Some('x' | 'X')) {
            self.eat();
            return self.hex_number();
        }
        let mut is_float = prefix_dot;
        let mut strip = false;
        while self.current < self.end {
            match self.peek() {
                Some(c) => match c {
                    '0'..='9' => {
                        self.eat();
                    }
                    #[cfg(feature = "under-number")]
                    '_' => {
                        self.eat();
                        strip = true;
                    }
                    '.' => {
                        if is_float {
                            return self.error(SiltError::InvalidNumber(self.get_sofar()));
                        }
                        is_float = true;
                        self.eat();
                    }
                    // exponent: `1e21`, `2.5E-3`
                    'e' | 'E' => {
                        is_float = true;
                        self.eat();
                        if matches!(self.peek(), Some('+' | '-')) {
                            self.eat();
                        }
                        if !matches!(self.peek(), Some('0'..='9')) {
                            return self.error(SiltError::InvalidNumber(self.get_sofar()));
                        }
                        while matches!(self.peek(), Some('0'..='9')) {
                            self.eat();
                        }
                        if matches!(self.peek(), Some('a'..='z' | 'A'..='Z' | '_' | '.')) {
                            return self.error(SiltError::InvalidNumber(self.get_sofar()));
                        }
                        break;
                    }
                    'a'..='z' | 'A'..='Z' => {
                        return self.error(SiltError::InvalidNumber(self.get_sofar()));
                    }
                    _ => break,
                },
                None => break,
            }
        }
        let cc = &self.source[self.start_token..self.current];
        let cc = if strip { cc.replace('_', "") } else { cc.to_string() };
        if is_float {
            match cc.parse::<f64>() {
                Ok(n) => self.send(Token::Number(n)),
                Err(_) => self.error(SiltError::NotANumber(cc)),
            }
        } else {
            match cc.parse::<i64>() {
                Ok(n) => self.send(Token::Integer(n)),
                // too big for an integer: a float, as in Lua
                Err(_) => match cc.parse::<f64>() {
                    Ok(n) => self.send(Token::Number(n)),
                    Err(_) => self.error(SiltError::NotANumber(cc)),
                },
            }
        }
    }

    /// The rest of a hex literal, after its `0x`: an integer (wrapping past 64
    /// bits, as in Lua, so `0xFFFFFFFFFFFFFFFF` is -1) or, with a `.` or a binary
    /// `p` exponent, a float (`0x1p4` is 16.0, `0x.8` is 0.5).
    fn hex_number(&mut self) -> TokenOption {
        let mut int: u64 = 0;
        let mut mantissa: f64 = 0.0;
        let mut exp: i32 = 0;
        let mut digits = 0;
        let mut is_float = false;
        let mut seen_dot = false;
        loop {
            match self.peek().copied() {
                Some(c) if c.is_ascii_hexdigit() => {
                    let d = c.to_digit(16).unwrap();
                    int = int.wrapping_mul(16).wrapping_add(d as u64);
                    mantissa = mantissa * 16.0 + d as f64;
                    if seen_dot {
                        exp -= 4;
                    }
                    digits += 1;
                    self.eat();
                }
                Some('.') if !seen_dot => {
                    seen_dot = true;
                    is_float = true;
                    self.eat();
                }
                // `0xFF_FF`, between digits, as in decimal literals
                #[cfg(feature = "under-number")]
                Some('_') if digits > 0 => {
                    self.eat();
                }
                _ => break,
            }
        }
        if digits == 0 {
            return self.error(SiltError::InvalidNumber(self.get_sofar()));
        }
        if matches!(self.peek(), Some('p' | 'P')) {
            is_float = true;
            self.eat();
            let neg = match self.peek() {
                Some('-') => {
                    self.eat();
                    true
                }
                Some('+') => {
                    self.eat();
                    false
                }
                _ => false,
            };
            let mut e: i32 = 0;
            let mut any = false;
            while let Some(c) = self.peek().copied().filter(char::is_ascii_digit) {
                e = e.saturating_mul(10).saturating_add(c as i32 - '0' as i32);
                any = true;
                self.eat();
            }
            if !any {
                return self.error(SiltError::InvalidNumber(self.get_sofar()));
            }
            exp = exp.saturating_add(if neg { -e } else { e });
        }
        if matches!(self.peek(), Some('a'..='z' | 'A'..='Z' | '_' | '.')) {
            return self.error(SiltError::InvalidNumber(self.get_sofar()));
        }
        if is_float {
            self.send(Token::Number(mantissa * 2f64.powi(exp)))
        } else {
            self.send(Token::Integer(int as i64))
        }
    }

    fn string(&mut self, apos: bool) -> TokenOption {
        // start column at the opening quote (not yet eaten: `column` is its index)
        self.column_start = self.column;
        self.line_start = self.line_number;
        self.eat();
        self.start_token = self.current;
        // Quoted strings decode escape sequences (long-bracket strings do not).
        // Decoded into bytes, since `\ddd` and `\xHH` name bytes (`"\xE2\x82\xAC"`
        // is "€"); the result must be valid UTF-8, as silt strings are `str`.
        let mut out: Vec<u8> = Vec::new();
        while self.current < self.end {
            let c = match self.peek() {
                Some(c) => *c,
                None => return self.error(SiltError::UnterminatedString),
            };
            match c {
                '\n' => return self.error(SiltError::UnterminatedString),
                '\'' if apos => {
                    self.eat();
                    return self.finish_string(out);
                }
                '"' if !apos => {
                    self.eat();
                    return self.finish_string(out);
                }
                '\\' => {
                    self.eat(); // consume the backslash
                    let e = match self.peek() {
                        Some(e) => *e,
                        None => return self.error(SiltError::UnterminatedString),
                    };
                    match e {
                        // \ddd: up to three decimal digits, one byte
                        '0'..='9' => {
                            let mut n: u32 = 0;
                            for _ in 0..3 {
                                match self.peek().copied().filter(char::is_ascii_digit) {
                                    Some(d) => {
                                        n = n * 10 + (d as u32 - '0' as u32);
                                        self.eat();
                                    }
                                    None => break,
                                }
                            }
                            if n > 255 {
                                return self.error(SiltError::Custom(format!(
                                    "decimal escape too large: \\{n}"
                                )));
                            }
                            out.push(n as u8);
                            continue;
                        }
                        // \xHH: exactly two hex digits, one byte
                        'x' => {
                            self.eat();
                            let mut n: u32 = 0;
                            for _ in 0..2 {
                                match self.peek().copied().filter(char::is_ascii_hexdigit) {
                                    Some(d) => {
                                        n = n * 16 + d.to_digit(16).unwrap();
                                        self.eat();
                                    }
                                    None => {
                                        return self.error(SiltError::Custom(
                                            "hexadecimal digit expected in \\x escape".into(),
                                        ))
                                    }
                                }
                            }
                            out.push(n as u8);
                            continue;
                        }
                        // \u{XXX}: a code point, written as UTF-8
                        'u' => {
                            self.eat();
                            if self.peek() != Some(&'{') {
                                return self.error(SiltError::Custom("missing '{' in \\u{xxxx}".into()));
                            }
                            self.eat();
                            let mut n: u32 = 0;
                            let mut any = false;
                            while let Some(d) = self.peek().copied().filter(char::is_ascii_hexdigit) {
                                n = n.saturating_mul(16).saturating_add(d.to_digit(16).unwrap());
                                any = true;
                                self.eat();
                            }
                            if !any || self.peek() != Some(&'}') {
                                return self.error(SiltError::Custom("malformed \\u{xxxx} escape".into()));
                            }
                            self.eat();
                            match char::from_u32(n) {
                                Some(ch) => {
                                    let mut buf = [0; 4];
                                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                                }
                                None => {
                                    return self.error(SiltError::Custom(format!(
                                        "\\u{{{n:X}}} is not a valid code point"
                                    )))
                                }
                            }
                            continue;
                        }
                        // \z: skip the following whitespace, newlines included
                        'z' => {
                            self.eat();
                            while let Some(&w) = self.peek() {
                                if !w.is_whitespace() {
                                    break;
                                }
                                self.eat();
                                if w == '\n' {
                                    self.new_line();
                                }
                            }
                            continue;
                        }
                        _ => {}
                    }
                    let decoded = match e {
                        'n' => Some('\n'),
                        't' => Some('\t'),
                        'r' => Some('\r'),
                        '\\' => Some('\\'),
                        '"' => Some('"'),
                        '\'' => Some('\''),
                        'a' => Some('\u{07}'), // bell
                        'b' => Some('\u{08}'), // backspace
                        'f' => Some('\u{0C}'), // form feed
                        'v' => Some('\u{0B}'), // vertical tab
                        _ => None,
                    };
                    match decoded {
                        Some(ch) => {
                            self.eat();
                            out.push(ch as u8);
                        }
                        None => return self.error(SiltError::UnexpectedCharacter(e)),
                    }
                }
                _ => {
                    self.eat();
                    let mut buf = [0; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        self.error(SiltError::UnterminatedString)
    }

    /// A quoted string's decoded bytes as a token: they must be UTF-8.
    fn finish_string(&mut self, out: Vec<u8>) -> TokenOption {
        match String::from_utf8(out) {
            Ok(s) => self.send(Token::StringLiteral(s.into_boxed_str())),
            Err(_) => self.error(SiltError::Custom(
                "escapes make this string invalid UTF-8 (silt strings are UTF-8)".into(),
            )),
        }
    }

    /// A long bracket string, `[[ … ]]` or `[==[ … ]==]`, with its first `[` eaten. As in
    /// Lua, a newline straight after the opening bracket is not part of the string.
    fn long_string(&mut self) -> TokenOption {
        let Some(level) = self.long_bracket_open() else {
            return self.error(SiltError::Custom("invalid long string delimiter".into()));
        };
        if self.peek() == Some(&'\r') {
            self.eat();
        }
        if self.peek() == Some(&'\n') {
            self.eat();
            self.new_line();
        }
        let from = self.current;
        match self.long_bracket_close(level) {
            Some(to) => {
                let s = self.source[from..to].to_string();
                self.send(Token::StringLiteral(s.into_boxed_str()))
            }
            None => self.error(SiltError::UnterminatedString),
        }
    }

    /// After a long bracket's first `[`: eat its `=`s and second `[`, returning its level
    /// (the number of `=`), or `None`, having eaten only the `=`s, when no `[` follows.
    fn long_bracket_open(&mut self) -> Option<usize> {
        let mut level = 0;
        while self.peek() == Some(&'=') {
            self.eat();
            level += 1;
        }
        if self.peek() == Some(&'[') {
            self.eat();
            Some(level)
        } else {
            None
        }
    }

    /// Eat through the close of a long bracket of `level` (`]]`, `]=]`, …), returning the
    /// byte offset the close starts at, or `None` at the end of the input.
    fn long_bracket_close(&mut self, level: usize) -> Option<usize> {
        loop {
            match *self.peek()? {
                '\n' => {
                    self.eat();
                    self.new_line();
                }
                ']' => {
                    let at = self.current;
                    self.eat();
                    let mut n = 0;
                    while n < level && self.peek() == Some(&'=') {
                        self.eat();
                        n += 1;
                    }
                    // a `]` that doesn't close is content; a following `]` is looked at again
                    if n == level && self.peek() == Some(&']') {
                        self.eat();
                        return Some(at);
                    }
                }
                _ => self.eat(),
            }
        }
    }

    fn word_eater(&mut self) {
        while self.current < self.end {
            match self.peek() {
                Some(c) => match c {
                    'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => self.eat(),
                    _ => break,
                },
                None => break,
            }
        }
    }

    fn get_flag(&mut self) -> TokenOption {
        // `--!word`: a per-file directive (`--!strict`, `--!local`). `eat_out`
        // consumes the char it returns, so word characters need no further eat.
        self.mode = Mode::Flag;
        self.set_start();
        let flag_of = |word: &str| match word.to_lowercase().as_str() {
            "strict" => Some(Flag::Strict),
            "local" => Some(Flag::Local),
            _ => None,
        };
        while self.current < self.end {
            match self.eat_out() {
                Some(c) => match c {
                    'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => {}
                    '\n' => {
                        let word = &self.source[self.start_token..self.current - 1];
                        let flag = flag_of(word);
                        self.new_line();
                        self.mode = Mode::Normal;
                        if let Some(f) = flag {
                            return self.send(Token::Flag(f));
                        }
                        break;
                    }
                    _ => {
                        let word = &self.source[self.start_token..self.current - c.len_utf8()];
                        if let Some(f) = flag_of(word) {
                            return self.send(Token::Flag(f));
                        }
                        self.set_start();
                    }
                },
                None => break,
            }
        }
        // the directive may end the file
        let word = &self.source[self.start_token..self.current.min(self.end)];
        let flag = flag_of(word);
        self.mode = Mode::Normal;
        flag.map(|f| self._send(Token::Flag(f)))
    }

    fn colon_blow(&mut self) -> TokenOption {
        while let Some(' ' | '\r' | '\t') = self.peek() {
            self.eat();
        }

        self.set_start();
        self.word_eater();
        self.mode = Mode::Normal;
        if self.start_token == self.current {
            return self.error(SiltError::ExpectedLocalIdentifier);
        }
        let cc = &self.source[self.start_token..self.current];
        self.send(Token::ColonIdentifier(cc.into()))
    }

    // fn look_ahead(&mut self, token: Token) -> TokenOption {
    //     match token{
    //         Token::Identifier(_)=>{
    //             match self.step(){
    //                 Some(Token::ArrowFunction)=>{
    //                     self.mode = Mode::LookAhead;
    //                     self.eat();
    //                     self.ahead_buffer.push(self.send(token));
    //                     return self.send(Token::ArrowFunction);
    //                 }
    //             }
    //         }
    //         Token::OpenParen
    //     }else{

    //     }
    //     while self.current < self.end {
    //         match self.step() {
    //             Some(Ok((tuple))) => {
    //                 if let Token::Identifier(_) | Token::Comma= tuple{
    //                     self.look_ahead( Some(Ok(tuple)));
    //                 }else{
    //                     break;
    //                 }
    //                 // continue

    //         }
    //     }
    //     self.send(token)
    // }

    pub fn step(&mut self) -> TokenOption {
        while self.current < self.end {
            let char = match self.peek() {
                Some(c) => *c,
                None => return None,
            };

            self.set_start();
            if let Some(res) = match char {
                '_' | 'a'..='z' | 'A'..='Z' => {
                    self.eat();
                    self.word_eater();
                    let cc = &self.source[self.start_token..self.current];
                    // TODO is there ever a scenario where a trie is faster then rust's match?
                    self.send(match cc {
                        "if" => Token::If,
                        "else" => Token::Else,
                        "elseif" => Token::ElseIf,
                        "end" => Token::End,
                        "for" => Token::For,
                        "while" => Token::While,
                        "function" => Token::Function,
                        "in" => Token::In,
                        "local" => Token::Local,
                        #[cfg(feature = "global")]
                        "global" => Token::Global,
                        "nil" => Token::Nil,
                        "not" => Token::Op(Operator::Not),
                        "or" => Token::Op(Operator::Or),
                        "repeat" => Token::Repeat,
                        "until" => Token::Until,
                        "return" => Token::Return,
                        "then" => Token::Then,
                        "true" => Token::True,
                        "false" => Token::False,
                        "and" => Token::Op(Operator::And),
                        "break" => Token::Break,
                        "do" => Token::Do,
                        "goto" => Token::Goto,
                        "class" => Token::Class,
                        "sprint" => Token::Print,
                        _ => Token::Identifier(cc.to_string()), //return self.look_ahead(Token::Identifier(Box::new(cc.to_string()))),
                    })
                }
                '0'..='9' => self.number(false),
                '.' => {
                    self.eat();
                    match self.peek() {
                        Some('0'..='9') => self.number(true),
                        Some('.') => {
                            self.eat();
                            match self.peek() {
                                Some('.') => self.eat_send(Token::VarArg),
                                #[cfg(feature = "compound-assignment")]
                                Some('=') => {
                                    self.eat();
                                    self.send(Token::ConcatAssign)
                                }
                                _ => self.send(Token::Op(Operator::Concat)),
                            }
                        }
                        _ => self.send(Token::Dot),
                    }
                }
                '=' => {
                    self.eat();
                    let t = match self.peek() {
                        Some('=') => {
                            self.eat();
                            Token::Op(Operator::Equal)
                        }
                        _ => Token::Assign,
                    };
                    self.send(t)
                }
                '+' => {
                    self.eat();
                    let t = match self.peek() {
                        #[cfg(feature = "compound-assignment")]
                        Some('=') => {
                            self.eat();
                            Token::AddAssign
                        }
                        _ => Token::Op(Operator::Add),
                    };
                    self.send(t)
                }
                '^' => {
                    self.eat();
                    let t = match self.peek() {
                        #[cfg(feature = "compound-assignment")]
                        Some('=') => {
                            self.eat();
                            Token::PowerAssign
                        }
                        _ => Token::Op(Operator::Exponent),
                    };
                    self.send(t)
                }
                '-' => {
                    self.eat();
                    match self.peek() {
                        Some('-') => {
                            // comment line
                            self.eat();
                            if let Some('!') = self.peek() {
                                // flag
                                self.eat();
                                self.get_flag()
                            } else if self.peek() == Some(&'[') {
                                self.eat(); // first '['
                                // `--[[ … ]]` / `--[==[ … ]==]` block comment: can be inline
                                // (code after it on the same line) or span lines; unterminated,
                                // it runs to the end. `--[` with no second `[` (after any
                                // `=`s) is an ordinary line comment.
                                match self.long_bracket_open() {
                                    Some(level) => {
                                        self.long_bracket_close(level);
                                    }
                                    None => self.eat_to_line_end(),
                                }
                                self.send(Token::Comment)
                            } else {
                                self.eat_to_line_end();
                                self.send(Token::Comment)
                            }
                        }
                        #[cfg(feature = "compound-assignment")]
                        Some('=') => {
                            self.eat();
                            self.send(Token::SubAssign)
                        }
                        #[cfg(feature = "arrow")]
                        Some('>') => {
                            self.eat();
                            self.send(Token::ArrowFunction)
                        }
                        _ => self.send(Token::Op(Operator::Sub)),
                    }
                }
                '/' => {
                    self.eat();
                    match self.peek() {
                        Some('/') => {
                            self.eat();
                            match self.peek() {
                                #[cfg(feature = "compound-assignment")]
                                Some('=') => {
                                    self.eat();
                                    self.send(Token::FloorDivideAssign)
                                }
                                _ => self.send(Token::Op(Operator::FloorDivide)),
                            }
                        }
                        #[cfg(feature = "compound-assignment")]
                        Some('=') => {
                            self.eat();
                            self.send(Token::DivideAssign)
                        }
                        _ => self.send(Token::Op(Operator::Divide)),
                    }
                }
                '*' => {
                    self.eat();
                    match self.peek() {
                        #[cfg(feature = "compound-assignment")]
                        Some('=') => {
                            self.eat();
                            self.send(Token::MultiplyAssign)
                        }
                        _ => self.send(Token::Op(Operator::Multiply)),
                    }
                }
                '%' => {
                    self.eat();
                    match self.peek() {
                        #[cfg(feature = "compound-assignment")]
                        Some('=') => {
                            self.eat();
                            self.send(Token::ModulusAssign)
                        }
                        _ => self.send(Token::Op(Operator::Modulus)),
                    }
                }
                '(' => {
                    self.eat();
                    self.send(Token::OpenParen)
                }
                ')' => {
                    self.eat();
                    self.send(Token::CloseParen)
                }
                ';' => {
                    self.eat();
                    self.send(Token::SemiColon)
                }
                ',' => {
                    self.eat();
                    self.send(Token::Comma)
                }
                '"' => self.string(false),
                '\'' => self.string(true),
                '<' => {
                    self.eat();
                    match self.peek() {
                        Some('=') => {
                            self.eat();
                            self.send(Token::Op(Operator::LessEqual))
                        }
                        Some('<') => {
                            self.eat();
                            self.send(Token::Op(Operator::ShiftLeft))
                        }
                        _ => self.send(Token::Op(Operator::Less)),
                    }
                }
                '>' => {
                    self.eat();
                    match self.peek() {
                        Some('=') => {
                            self.eat();
                            self.send(Token::Op(Operator::GreaterEqual))
                        }
                        Some('>') => {
                            self.eat();
                            self.send(Token::Op(Operator::ShiftRight))
                        }
                        _ => self.send(Token::Op(Operator::Greater)),
                    }
                }
                '&' => {
                    self.eat();
                    self.send(Token::Op(Operator::BitAnd))
                }
                '|' => {
                    self.eat();
                    self.send(Token::Op(Operator::BitOr))
                }
                '?' => {
                    self.eat();
                    self.send(Token::Question)
                }
                '[' => {
                    self.eat();
                    match self.peek() {
                        Some(c) => match c {
                            '[' | '=' => self.long_string(),
                            _ => self.send(Token::OpenBracket),
                        },
                        None => self.send(Token::OpenBracket),
                    }
                }
                ']' => {
                    self.eat();
                    self.send(Token::CloseBracket)
                }
                '{' => {
                    self.eat();
                    self.send(Token::OpenBrace)
                }
                '}' => {
                    self.eat();
                    self.send(Token::CloseBrace)
                }
                ' ' | '\r' | '\t' => {
                    self.eat();
                    None
                }
                '\n' => {
                    self.eat();
                    self.new_line();
                    None
                }
                '#' => {
                    self.eat();
                    self.send(Token::Op(Operator::Length))
                }
                ':' => {
                    self.eat();
                    match self.peek() {
                        Some(':') => {
                            self.eat();
                            self.send(Token::ColonColon)
                        }
                        #[cfg(feature = "short-declare")]
                        Some('=') => {
                            self.eat();
                            self.send(Token::Op(Operator::ColonEquals))
                        }
                        _ => {
                            self.send(Token::Colon)
                            // trust me on this, it's easier to parse this way
                            // let t = self.colon_blow();
                            // self.add(t);
                        }
                    }
                }
                '~' => {
                    self.eat();
                    match self.peek() {
                        Some('=') => {
                            self.eat();
                            self.send(Token::Op(Operator::NotEqual))
                        }
                        _ => self.send(Token::Op(Operator::Tilde)),
                    }
                }
                #[cfg(feature = "bang")]
                '!' => {
                    self.eat();
                    match self.peek() {
                        Some('=') => {
                            self.eat();
                            self.send(Token::Op(Operator::NotEqual))
                        }
                        _ => self.send(Token::Op(Operator::Not)),
                    }
                }
                cw => {
                    let re = self.error(SiltError::UnexpectedCharacter(cw));
                    self.eat();
                    re
                }
            } {
                return Some(res);
            }
        }
        None
    }
}
