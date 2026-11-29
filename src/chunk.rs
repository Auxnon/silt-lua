use std::vec;

use crate::{
    lstr::LuaStr,
    code::{ConstIndex, OpCode},
    error::TokenCell,
    value::Value,
};
use gc_arena::{Collect, Mutation};

// TODO benchmark/compare to using a manually resized array
#[derive(Default, Collect)]
#[collect(no_drop)]
pub struct Chunk<'chnk> {
    pub code: Vec<OpCode>,
    constants: Vec<Value<'chnk>>, //TODO VALUE ARRAY typedef faster?
    locations: Vec<(usize, usize)>,
    /// Per-instruction source span (start, inclusive end) for error snippets:
    /// the whole expression or statement the instruction belongs to.
    spans: Vec<(TokenCell, TokenCell)>,
    valid: bool,
    /// Where each number constant already sits, by its exact bits, so a value
    /// used many times (a data file's thousands of `1`s) takes one slot.
    #[collect(require_static)]
    numbers: crate::hash::FxMap<(bool, u64), usize>,
}

impl<'chnk> Chunk<'chnk> {
    pub fn new() -> Self {
        Self {
            code: vec![],
            constants: vec![],
            locations: vec![],
            spans: vec![],
            valid: true,
            numbers: Default::default(),
        }
    }
    // capacity < 8 ? 8: capacity*2

    pub fn write_code(&mut self, byte: OpCode, location: TokenCell) -> usize {
        self.write_code_span(byte, location, (location, location))
    }

    pub fn write_code_span(
        &mut self,
        byte: OpCode,
        location: TokenCell,
        span: (TokenCell, TokenCell),
    ) -> usize {
        // TODO https://shnatsel.medium.com/how-to-avoid-bounds-checks-in-rust-without-unsafe-f65e618b4c1e
        self.code.push(byte);
        self.locations.push(location);
        self.spans.push(span);
        self.code.len() - 1
    }

    pub fn patch_last(&mut self, byte: OpCode) {
        // self.code.insert(self.code.kle, element);
        if let Some(last) = self.code.last_mut() {
            *last = byte;
        }
    }

    pub fn drop_last(&mut self) {
        self.code.pop();
        self.locations.pop();
        self.spans.pop();
    }

    pub fn drop_last_if(&mut self, byte: &OpCode) -> bool {
        if let Some(a) = self.code.last() {
            if a == byte {
                self.drop_last();
                return true;
            }
        }
        false
    }

    pub fn read_last_code(&self) -> &OpCode {
        self.code.last().unwrap()
    }

    pub fn write_constant(&mut self, value: Value<'chnk>) -> usize {
        // println!("add constant (size is {})", self.constants.len());
        // The caller narrows this to ConstIndex and must check it fits first
        // (Compiler::const_index) — past ConstIndex::MAX it would wrap.
        // A repeated number reuses its slot: `1` and `1.0` stay distinct, and so
        // do `0.0` and `-0.0`, since the key is the type plus the exact bits.
        let key = match value {
            Value::Integer(i) => Some((true, i as u64)),
            Value::Number(n) => Some((false, n.to_bits())),
            _ => None,
        };
        if let Some(key) = key {
            if let Some(&i) = self.numbers.get(&key) {
                return i;
            }
            self.numbers.insert(key, self.constants.len());
        }
        self.constants.push(value);
        self.constants.len() - 1
    }

    // TODO lets change to a hashmap, cant see an advantage not to so far
    /** for global identifiers we attempt to resolve to an existing global variable if it exists and return that index */
    pub fn write_identifier(&mut self, mc: &Mutation<'chnk>, identifier: String, id: u64) -> usize {
        match self.constants.iter().enumerate().position(|(_i, x)| {
            if let Value::String(s) = x {
                s.as_str() == identifier
            } else {
                false
            }
        }) {
            Some(i) => i,
            None => self.write_constant(Value::String(LuaStr::gc_const(mc, identifier, id))),
        }
    }

    pub fn write_value(&mut self, value: Value<'chnk>, location: TokenCell) {
        let u = self.write_constant(value);
        self.write_code(
            OpCode::CONSTANT {
                constant: u as ConstIndex,
            },
            location,
        );
    }

    pub fn get_constant(&self, index: ConstIndex) -> &Value<'chnk> {
        &self.constants[index as usize]
    }

    pub fn copy_constant(&self, index: ConstIndex) -> Value<'chnk> {
        self.constants[index as usize].clone()
    }

    /// Number of constants stored in this chunk.
    pub fn constants_len(&self) -> usize {
        self.constants.len()
    }

    /// Replace the constant at `index` with `value`.  A no-op if `index` is out of bounds.
    pub fn patch_constant(&mut self, index: usize, value: Value<'chnk>) {
        if index < self.constants.len() {
            self.constants[index] = value;
        }
    }

    /// Line number of the last instruction in this chunk, or 0 if the chunk is empty.
    pub fn last_line(&self) -> usize {
        self.locations.last().map(|&(line, _)| line).unwrap_or(0)
    }

    pub fn invalidate(&mut self) {
        self.valid = false;
    }
    pub fn is_valid(&self) -> bool {
        self.valid
    }

    // fn add_constant(&mut self, value: Value) -> usize {
    //     self.constants.write_value(value)
    // }
    pub fn print_constants(&self) {
        println!("constants: {}", self.constants.len());
        self.constants.iter().for_each(|c| {
            print!("▐ {} ", c);
        });
        println!("▐");
    }

    pub fn print_chunk(&self, name: &Option<String>) {
        match name {
            Some(n) => println!("=== Chunk ({}) ===", n),
            None => println!("=== Root Chunk ==="),
        }
        println!("code chunk: {}", self.code.len());
        let mut last = 0;
        for (i, c) in self.code.iter().enumerate() {
            let l = self.locations[i];
            if last == l.0 {
                print!("   ");
            } else {
                print!("{:03}", l.0);
            }
            // println!("{} {}:{}", c, l.0, l.1);
            let constant = match c {
                OpCode::CONSTANT { constant }
                | OpCode::DEFINE_GLOBAL { constant }
                | OpCode::GET_GLOBAL { constant }
                | OpCode::SET_GLOBAL { constant }
                | OpCode::DEFINE_LOCAL { constant } => {
                    format!("({})", &self.constants[*constant as usize])
                }
                OpCode::GET_LOCAL { index } | OpCode::SET_LOCAL { index } => {
                    format!("(${})", index)
                }
                _ => String::new(),
            };

            println!(":{:02} | {} {}", l.1, c, constant);
            last = l.0;
        }
        self.print_constants();
        self.constants.iter().for_each(|c| {
            if let Value::Function(f) = c {
                let fname = &f.name;
                let next_name = match fname {
                    Some(_) => fname,
                    None => &Some("anon-fn".to_string()),
                };
                f.chunk.print_chunk(next_name);
            }
        });
    }

    pub fn free(&mut self) {
        self.code.clear();
        self.constants.clear();
        self.locations.clear();
        self.spans.clear();
    }

    /// Source span (start, inclusive end) of the instruction at `index`.
    pub fn get_span(&self, index: usize) -> (TokenCell, TokenCell) {
        match self.spans.get(index) {
            Some(s) => *s,
            None => ((0, 0), (0, 0)),
        }
    }

    pub fn get_loc(&self, index: usize) -> (usize, usize) {
        // TODO there are circumstances where this overflows, why? Are we getting bad error
        // handling? this match is a panic resolver
        match self.locations.get(index) {
            Some(s) => *s,
            None => (0, 0),
        }
    }
}
